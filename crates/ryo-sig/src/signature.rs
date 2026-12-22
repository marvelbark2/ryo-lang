//! The split of an entry line's text: the balance of its brackets, the
//! parameters and the result of a signature.
//!
//! The split works on text. It knows brackets, string literals and the
//! commas and `=` outside them, and no type, default or type parameter:
//! those are the signature reader's (T-SL-07), which parses the same text
//! with the language's parser. What a text split cannot tell apart is
//! listed in README section 5.1.
//!
//! Offsets count bytes from the start of the text given, except where a
//! function is told where that text begins in the file.

use super::error::ManifestErrorKind;
use super::model::{Param, ParamForm};
use super::parse::{is_lower_name, is_upper_name, range};

/// Which brackets a scan tracks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Brackets {
    /// `(`, `[`, `{` and `<`: a signature. `->` and `..<` hold none.
    WithAngles,
    /// `(`, `[` and `{`: a definition, whose `require` may compare.
    WithoutAngles,
}

/// What a scan stops at.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Token {
    /// An opening bracket, given as the bracket that closes it.
    Open(u8),
    Close(u8),
    /// A string literal that the text does not close.
    OpenString,
    Comma,
    Equals,
    Arrow,
}

/// The tokens of a text, each with its offset. String literals are skipped,
/// their escapes included.
struct Scan<'a> {
    text: &'a [u8],
    at: usize,
    brackets: Brackets,
}

impl<'a> Scan<'a> {
    fn new(text: &'a str, brackets: Brackets) -> Scan<'a> {
        Scan {
            text: text.as_bytes(),
            at: 0,
            brackets,
        }
    }

    /// The offset just after the string literal that begins at `start`, or
    /// `None` if nothing closes it.
    fn string_end(&self, start: usize) -> Option<usize> {
        let mut at = start + 1;
        loop {
            match self.text.get(at)? {
                b'\\' => at += 2,
                b'"' => return Some(at + 1),
                _ => at += 1,
            }
        }
    }
}

impl Iterator for Scan<'_> {
    type Item = (usize, Token);

    fn next(&mut self) -> Option<(usize, Token)> {
        let angles = self.brackets == Brackets::WithAngles;
        loop {
            let start = self.at;
            let rest = self.text.get(start..)?;
            let byte = *rest.first()?;
            self.at += 1;
            let token = match byte {
                b'(' => Token::Open(b')'),
                b'[' => Token::Open(b']'),
                b'{' => Token::Open(b'}'),
                b'<' if angles => Token::Open(b'>'),
                b')' | b']' | b'}' => Token::Close(byte),
                b'>' if angles => Token::Close(byte),
                b',' => Token::Comma,
                b'=' => Token::Equals,
                b'-' if rest.starts_with(b"->") => {
                    self.at = start + 2;
                    Token::Arrow
                }
                b'.' if rest.starts_with(b"..<") => {
                    self.at = start + 3;
                    continue;
                }
                b'"' => match self.string_end(start) {
                    Some(end) => {
                        self.at = end;
                        continue;
                    }
                    None => {
                        self.at = self.text.len();
                        Token::OpenString
                    }
                },
                _ => continue,
            };
            return Some((start, token));
        }
    }
}

/// Reads `text` up to the end of the bracket that opens it, or to its own
/// end if `whole`. Returns the offset just after what was read.
///
/// # Errors
///
/// The offset of the first closing bracket that does not match the innermost
/// open one or closes nothing; or else, of what is still open at the end of
/// the text, the innermost bracket or string.
fn read(text: &str, brackets: Brackets, whole: bool) -> Result<usize, usize> {
    let mut open: Vec<(u8, usize)> = Vec::new();
    for (at, token) in Scan::new(text, brackets) {
        match token {
            Token::Open(closing) => open.push((closing, at)),
            Token::Close(byte) => {
                if open.pop().is_none_or(|(closing, _)| closing != byte) {
                    return Err(at);
                }
                if open.is_empty() && !whole {
                    return Ok(at + 1);
                }
            }
            // It runs to the end of the text, inside every open bracket.
            Token::OpenString => return Err(at),
            Token::Comma | Token::Equals | Token::Arrow => {}
        }
    }
    match open.last() {
        Some(&(_, at)) => Err(at),
        None => Ok(text.len()),
    }
}

/// Checks the balance of all of `text`.
///
/// # Errors
///
/// As [`group`].
pub(crate) fn balance(text: &str, brackets: Brackets) -> Result<(), usize> {
    read(text, brackets, true).map(|_| ())
}

/// The offset just after the bracket that closes the one `text` begins with.
/// What follows it is not read.
///
/// # Errors
///
/// The offset of the first closing bracket that does not match the innermost
/// open one or closes nothing; or else, of what is still open at the end of
/// the text, the innermost bracket or string.
pub(crate) fn group(text: &str, brackets: Brackets) -> Result<usize, usize> {
    read(text, brackets, false)
}

/// The offsets of the tokens of a balanced signature text that stand
/// outside every bracket and are `wanted`.
fn outside(text: &str, wanted: Token) -> impl Iterator<Item = usize> {
    let mut depth = 0usize;
    Scan::new(text, Brackets::WithAngles).filter_map(move |(at, token)| {
        match token {
            Token::Open(_) => depth += 1,
            Token::Close(_) => depth = depth.saturating_sub(1),
            _ => {}
        }
        (depth == 0 && token == wanted).then_some(at)
    })
}

/// Whether a parameter, given as the split found it, has a default.
pub(crate) fn has_default(param: &str) -> bool {
    outside(param, Token::Equals).next().is_some()
}

/// A fault of a signature: the offsets in the file where it begins and ends,
/// and what it is.
pub(crate) type Fault = (usize, usize, ManifestErrorKind);

/// Splits a signature, which begins with `(` or `<`, into its parameters.
/// Returns them and the offset where the result type begins. `file_at` is
/// the offset of the signature in the file, from whose start every offset
/// returned counts; `module` says whether the file is a module's.
pub(crate) fn split(
    signature: &str,
    file_at: usize,
    module: bool,
) -> Result<(Vec<Param>, usize), Fault> {
    let unbalanced = |at: usize| {
        let at = file_at + at;
        (at, at + 1, ManifestErrorKind::UnbalancedSignature)
    };
    balance(signature, Brackets::WithAngles).map_err(unbalanced)?;

    let list = if signature.starts_with('<') {
        group(signature, Brackets::WithAngles).map_err(unbalanced)?
    } else {
        0
    };
    match signature[list..].chars().next() {
        Some('(') => {}
        Some(found) => {
            let at = file_at + list;
            return Err((
                at,
                at + found.len_utf8(),
                ManifestErrorKind::SignatureStart { found },
            ));
        }
        None => {
            let at = file_at + list;
            return Err((at, at, ManifestErrorKind::MissingSignature));
        }
    }
    let end = list + group(&signature[list..], Brackets::WithAngles).map_err(unbalanced)?;

    let inside = &signature[list + 1..end - 1];
    let mut params = Vec::new();
    let mut last_is_function = false;
    if !inside.is_empty() {
        let mut start = 0;
        let ends = outside(inside, Token::Comma).chain([inside.len()]);
        for (index, comma) in ends.enumerate() {
            let at = file_at + list + 1 + start;
            let (param, is_function) = parameter(&inside[start..comma], at, index, module)?;
            params.push(param);
            last_is_function = is_function;
            start = comma + 1;
        }
    }

    let count = params.len();
    for (index, param) in params.iter().enumerate() {
        let rest = matches!(param.form, ParamForm::JobRest | ParamForm::ContextRest);
        let in_place = index + 1 == count || (index + 2 == count && last_is_function);
        if rest && !in_place {
            let at = param.range.start() as usize;
            return Err((at, at + "...".len(), ManifestErrorKind::MisplacedRest));
        }
    }

    let after = file_at + end;
    match signature[end..].strip_prefix(" -> ") {
        Some(result) if !result.is_empty() && !result.starts_with([' ', '\t']) => {
            Ok((params, after + " -> ".len()))
        }
        _ => Err((after, after, ManifestErrorKind::MissingResult)),
    }
}

/// Reads one parameter, given with the spaces around it: what stands between
/// two commas, or a comma and a parenthesis. `file_at` is the offset of that
/// text in the file, and the first parameter has the index 0. Returns the
/// parameter and whether it is function-typed.
fn parameter(
    written: &str,
    file_at: usize,
    index: usize,
    module: bool,
) -> Result<(Param, bool), Fault> {
    let end = file_at + written.len();
    let text = written.trim_start_matches(' ');
    let spaces = written.len() - text.len();
    let from = file_at + spaces;
    if text.is_empty() {
        // Reported at the `,` or `)` that ends it.
        return Err((end, end + 1, ManifestErrorKind::MalformedParameter));
    }
    let malformed = || (from, end, ManifestErrorKind::MalformedParameter);
    let param = |form| Param {
        range: range(from, end),
        form,
    };
    // One space after a comma, none after `(`, and none after any parameter.
    if spaces != usize::from(index > 0) || text.ends_with([' ', '\t']) {
        return Err(malformed());
    }
    if let Some(rest) = text.strip_prefix("...") {
        let form = match rest {
            "job" => ParamForm::JobRest,
            "context" => ParamForm::ContextRest,
            _ => return Err(malformed()),
        };
        return Ok((param(form), false));
    }

    let (var, named) = match text.strip_prefix("var ") {
        Some(named) => (true, named),
        None => (false, text),
    };
    let name_len = named
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(named.len());
    let name = &named[..name_len];
    let Some(typed) = named[name_len..].strip_prefix(": ") else {
        return Err(malformed());
    };
    let (ty, has_default) = match outside(typed, Token::Equals).next() {
        Some(equals) => {
            let (Some(ty), Some(default)) = (
                typed[..equals].strip_suffix(' '),
                typed[equals + 1..].strip_prefix(' '),
            ) else {
                return Err(malformed());
            };
            if default.is_empty() || default.starts_with([' ', '\t']) {
                return Err(malformed());
            }
            (ty, true)
        }
        None => (typed, false),
    };
    if ty.is_empty() || ty.starts_with([' ', '\t']) || ty.ends_with([' ', '\t']) {
        return Err(malformed());
    }

    // Forms 2 and 3 are the whole type, without a default. With anything
    // more the parameter is ordinary text, which the reader refuses.
    let type_argument = ty
        .strip_prefix("type<")
        .and_then(|inner| inner.strip_suffix('>'))
        .is_some_and(is_upper_name);
    let form = if type_argument && !has_default {
        ParamForm::TypeArgument
    } else if ty == "job" && !has_default {
        ParamForm::Job
    } else {
        ParamForm::Ordinary
    };
    if var && form != ParamForm::Ordinary {
        return Err(malformed());
    }
    if is_upper_name(name) && ty.starts_with("type<") {
        let start = end - named.len();
        return Err((
            start,
            start + name.len(),
            ManifestErrorKind::TypeArgumentNameNotLower {
                name: name.to_owned(),
            },
        ));
    }
    if !is_lower_name(name) {
        return Err(malformed());
    }
    if var {
        let at_var = |kind| (from, from + "var".len(), kind);
        if index > 0 {
            return Err(at_var(ManifestErrorKind::UpdatingReceiverNotFirst));
        }
        if module {
            return Err(at_var(ManifestErrorKind::UpdatingReceiverInModule));
        }
        return Ok((param(ParamForm::UpdatedReceiver), is_function(ty)));
    }
    Ok((param(form), is_function(ty)))
}

/// Whether a type's text is a function type: it begins with `(` and has `->`
/// outside every bracket after the matching `)`.
fn is_function(ty: &str) -> bool {
    ty.starts_with('(') && outside(ty, Token::Arrow).next().is_some()
}

#[cfg(test)]
mod tests {
    use super::{Brackets, Token, balance, group, is_function, outside};

    #[test]
    fn a_group_ends_at_its_own_bracket() {
        let with = Brackets::WithAngles;
        let without = Brackets::WithoutAngles;
        assert_eq!(group("(a, (b)) rest)", with), Ok(8));
        assert_eq!(group("<T: a>(", with), Ok(6));
        assert_eq!(group("{ a < b }", without), Ok(9));
        assert_eq!(group("{ s = \"}\" }", without), Ok(11));
        assert_eq!(group("(a", with), Err(0));
        assert_eq!(group("(a]", with), Err(2));
        assert_eq!(balance("a)", with), Err(1));
        assert_eq!(balance("(a) (b", with), Err(4));
        assert_eq!(balance("(a) (b)", with), Ok(()));
        // An escape at the very end of the text closes nothing.
        assert_eq!(balance("(\"\\", with), Err(1));
        // Characters of more than one byte.
        assert_eq!(balance("(é \"ü)\" …)", with), Ok(()));
    }

    #[test]
    fn arrows_and_ranges_hold_no_bracket() {
        assert_eq!(
            balance("(x: float(0..<1)) -> int", Brackets::WithAngles),
            Ok(())
        );
        let commas: Vec<usize> =
            outside("a: map<str, int>, b: (c, d) -> e, f", Token::Comma).collect();
        assert_eq!(commas, [16, 32]);
    }

    #[test]
    fn function_types() {
        for ty in ["() -> T", "(int, str) -> bool", "(int) -> (int) -> int"] {
            assert!(is_function(ty), "{ty}");
        }
        for ty in [
            "int",
            "(() -> T)?",
            "[() -> T]",
            "(int, str)",
            "{ f: () -> T }",
        ] {
            assert!(!is_function(ty), "{ty}");
        }
    }
}
