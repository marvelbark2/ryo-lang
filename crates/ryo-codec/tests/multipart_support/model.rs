//! What a `multipart/form-data` body means, worked out slowly.
//!
//! It has the whole body in front of it and looks for everything that is wrong
//! with it, in any order, to choose the first error in the end. It shares
//! nothing with the crate, not even a constant, and knows nothing of chunks.
//! `fuzz/multipart` uses it too, so it needs nothing but `std`.

use std::ops::Range;

pub const HEAD: usize = 16 * 1024;
pub const PARTS: usize = 10_000;
pub const TEXT: usize = 8 * 1024 * 1024;

/// What is wrong with a body.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Wrong {
    HeadTooLong,
    TooManyParts,
    TextTooLong,
    NotUtf8,
    Malformed,
}

/// An error, and the byte of the body that shows it; `None` if only its end
/// does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Bad {
    pub what: Wrong,
    pub at: Option<usize>,
}

/// What a part gives.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Value {
    Text(String),
    File {
        filename: String,
        media: String,
        range: Range<usize>,
    },
}

/// An error on its way to be chosen. The one that is shown first counts; of two
/// that one byte shows, a limit, and then the one that has begun before.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Found {
    shown: usize,
    no_limit: bool,
    begins: usize,
    what: Wrong,
}

fn found(what: Wrong, shown: usize, begins: usize) -> Found {
    Found {
        shown,
        no_limit: matches!(what, Wrong::NotUtf8 | Wrong::Malformed),
        begins,
        what,
    }
}

/// The parts of `body`, by name.
pub fn read(boundary: &str, body: &[u8]) -> Result<Vec<(String, Value)>, Bad> {
    // All places in here are two larger than those in the body.
    let text = [b"\r\n", body].concat();
    let bad = |what, at: Option<usize>| Bad {
        what,
        at: at.map(|at| at - 2),
    };
    let delimiter = [b"\r\n--", boundary.as_bytes()].concat();
    let mut parts = Vec::new();
    let mut held = 0;
    let Some(first) = find(&text, 0, &delimiter) else {
        return Err(bad(Wrong::Malformed, None));
    };
    let mut at = first + delimiter.len();
    loop {
        // Behind a delimiter.
        if text[at..].starts_with(b"--") {
            return Ok(parts);
        }
        if text[at..].starts_with(b"-") {
            let next = Some(at + 1).filter(|at| *at < text.len());
            return Err(bad(Wrong::Malformed, next));
        }
        while matches!(text.get(at), Some(b' ' | b'\t')) {
            at += 1;
        }
        for expected in b"\r\n" {
            match text.get(at) {
                Some(b) if b == expected => at += 1,
                Some(_) => return Err(bad(Wrong::Malformed, Some(at))),
                None => return Err(bad(Wrong::Malformed, None)),
            }
        }
        if parts.len() == PARTS {
            return Err(bad(Wrong::TooManyParts, Some(at - 1)));
        }

        // The head.
        let head = match read_head(&text[at..], &delimiter[2..]) {
            Ok(head) => head,
            Err(Some(e)) => return Err(bad(e.what, Some(at + e.shown))),
            Err(None) => return Err(bad(Wrong::Malformed, None)),
        };
        let begin = at + head.len;
        held += head.name.len();
        held += head.filename.as_ref().map_or(0, String::len);
        held += head.media.as_ref().map_or(0, String::len);
        if held > TEXT {
            return Err(bad(Wrong::TextTooLong, Some(begin - 1)));
        }

        // The content.
        let end = find(&text, begin - 2, &delimiter);
        let content = &text[begin..end.unwrap_or(text.len()).max(begin)];
        if head.filename.is_none() {
            let mut errors = Vec::new();
            if let Some((shown, begins)) = broken(content) {
                errors.push(found(Wrong::NotUtf8, begin + shown, begin + begins));
            } else if let (Some(end), Err(e)) = (end, std::str::from_utf8(content)) {
                let begins = begin + e.valid_up_to();
                errors.push(found(Wrong::NotUtf8, end, begins));
            }
            if content.len() > TEXT - held {
                let first = begin + TEXT - held;
                if let Some(shown) = known_as_content(&text, begin - 2, first, &delimiter) {
                    errors.push(found(Wrong::TextTooLong, shown, first));
                }
            }
            if let Some(e) = errors.iter().min() {
                return Err(bad(e.what, Some(e.shown)));
            }
            held += content.len();
        }
        let Some(end) = end else {
            return Err(bad(Wrong::Malformed, None));
        };
        let value = match head.filename {
            None => Value::Text(String::from_utf8(content.to_vec()).unwrap()),
            Some(filename) if filename.is_empty() && content.is_empty() => {
                Value::Text(String::new())
            }
            Some(filename) => Value::File {
                filename,
                media: head
                    .media
                    .unwrap_or_else(|| "application/octet-stream".to_owned()),
                range: begin - 2..begin - 2 + content.len(),
            },
        };
        parts.push((head.name, value));
        at = end + delimiter.len();
    }
}

/// The byte that shows that the one at `at` is content and not in a delimiter.
/// One may begin at `from` at the earliest.
fn known_as_content(text: &[u8], from: usize, at: usize, delimiter: &[u8]) -> Option<usize> {
    for begin in from..=at {
        let same = text[begin..]
            .iter()
            .zip(delimiter)
            .take_while(|(a, b)| a == b)
            .count();
        if begin + same > at {
            return Some(begin + same).filter(|at| *at < text.len());
        }
    }
    Some(at)
}

fn find(text: &[u8], from: usize, what: &[u8]) -> Option<usize> {
    let mut windows = text[from..].windows(what.len());
    windows.position(|w| w == what).map(|at| from + at)
}

/// The byte that shows that a text is not UTF-8, and the first one of the
/// character that is none.
fn broken(text: &[u8]) -> Option<(usize, usize)> {
    let begins = std::str::from_utf8(text).err()?.valid_up_to();
    (begins..text.len())
        .find(|&at| {
            let so_far = std::str::from_utf8(&text[begins..=at]);
            so_far.is_err_and(|e| e.error_len().is_some())
        })
        .map(|at| (at, begins))
}

fn blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

fn token(c: char) -> bool {
    c.is_ascii_graphic() && !"\"(),/:;<=>?@[\\]{}".contains(c)
}

struct Head {
    len: usize,
    name: String,
    filename: Option<String>,
    media: Option<String>,
}

/// The head that `text` begins with. An error of `None` is that it has no end.
/// None of its lines begins with `never`.
fn read_head(text: &[u8], never: &[u8]) -> Result<Head, Option<Found>> {
    let len = match text.starts_with(b"\r\n") {
        true => Some(2),
        false => find(text, 0, b"\r\n\r\n").map(|at| at + 4),
    };
    let seen = &text[..len.unwrap_or(text.len())];
    let mut errors = Vec::new();
    if seen.len() > HEAD {
        errors.push(found(Wrong::HeadTooLong, HEAD, HEAD));
    }
    if let Some((shown, begins)) = broken(seen) {
        errors.push(found(Wrong::NotUtf8, shown, begins));
    }
    for (i, b) in seen.iter().enumerate() {
        match b {
            b'\r' if matches!(seen.get(i + 1), None | Some(b'\n')) => {}
            b'\r' => errors.push(found(Wrong::Malformed, i + 1, i)),
            b'\n' if i > 0 && seen[i - 1] == b'\r' => {}
            0..=8 | 10..=31 | 127 => errors.push(found(Wrong::Malformed, i, i)),
            _ => {}
        }
    }

    let (mut names, mut types, mut disposed) = (Vec::new(), Vec::new(), 0);
    let mut begin = 0;
    while begin < seen.len() {
        let line_end = find(seen, begin, b"\r\n");
        let end = line_end.unwrap_or(seen.len());
        let line = &seen[begin..end];
        if line.starts_with(never) {
            let shown = begin + never.len() - 1;
            errors.push(found(Wrong::Malformed, shown, begin));
        }
        let line = match std::str::from_utf8(line) {
            Ok(line) => line,
            Err(e) => std::str::from_utf8(&line[..e.valid_up_to()]).unwrap(),
        };
        let strange = line.char_indices().find(|(_, c)| !token(*c));
        match strange {
            Some((colon, ':')) if colon > 0 => {
                let value = line[colon + 1..].trim_matches(blank);
                let good = match line[..colon].to_ascii_lowercase().as_str() {
                    "content-disposition" => {
                        disposed += 1;
                        names.extend(disposition(value));
                        disposed == 1 && names.len() == 1
                    }
                    "content-type" => {
                        types.push(value.to_owned());
                        types.len() == 1
                    }
                    "content-transfer-encoding" => {
                        let value = value.to_ascii_lowercase();
                        value == "7bit" || value == "8bit" || value == "binary"
                    }
                    _ => true,
                };
                if !good && line_end.is_some() {
                    errors.push(found(Wrong::Malformed, end + 1, end + 1));
                }
            }
            // It may be the empty line; if not, the byte behind it says so.
            Some((0, '\r')) => {}
            Some((i, c)) => {
                let begins = begin + i;
                let shown = begins + c.len_utf8() - 1;
                errors.push(found(Wrong::Malformed, shown, begins));
            }
            // Nothing but a name up to the line's end.
            None if line_end.is_some() && end > begin => {
                errors.push(found(Wrong::Malformed, end, end));
            }
            None => {}
        }
        begin = end + 2;
    }
    if let (Some(len), 0) = (len, disposed) {
        errors.push(found(Wrong::Malformed, len - 1, len - 1));
    }
    if let Some(e) = errors.into_iter().min() {
        return Err(Some(e));
    }
    let len = len.ok_or(None)?;
    let (name, filename) = names.remove(0);
    Ok(Head {
        len,
        name,
        filename,
        media: types.pop(),
    })
}

/// The name and the file name of a part.
fn disposition(value: &str) -> Option<(String, Option<String>)> {
    let (what, all) = parameters(value)?;
    let given = |name: &str| -> Vec<&String> {
        let same = all.iter().filter(|(n, _)| n.to_ascii_lowercase() == name);
        same.map(|(_, value)| value).collect()
    };
    let (names, filenames) = (given("name"), given("filename"));
    let good = what.eq_ignore_ascii_case("form-data") && names.len() == 1 && filenames.len() < 2;
    good.then(|| (names[0].clone(), filenames.first().map(|s| s.to_string())))
}

/// The boundary that a media type names.
pub fn boundary(content_type: &str) -> Option<String> {
    let params = &content_type[content_type.find(';')?..];
    let (_, all) = parameters(params)?;
    let mut given = all
        .into_iter()
        .filter(|(n, _)| n.to_lowercase() == "boundary");
    let (_, value) = given.next()?;
    let allowed = |c: char| c.is_ascii_alphanumeric() || "'()+_,-./:=? ".contains(c);
    let good = given.next().is_none()
        && (1..=70).contains(&value.len())
        && value.chars().all(allowed)
        && !value.ends_with(' ');
    good.then_some(value)
}

/// What stands before the parameters, and their names and values.
type Parameters = (String, Vec<(String, String)>);

/// Reads one character after the other.
fn parameters(text: &str) -> Option<Parameters> {
    let c: Vec<char> = text.chars().collect();
    let at = |i: usize| c.get(i).copied();
    let ends = |i: usize| at(i).is_none_or(|c| c == ';' || blank(c));
    let mut i = 0;
    let mut first = String::new();
    while !ends(i) {
        first.push(c[i]);
        i += 1;
    }
    let mut all = Vec::new();
    loop {
        while at(i).is_some_and(blank) {
            i += 1;
        }
        match at(i) {
            None => return Some((first, all)),
            Some(';') => i += 1,
            Some(_) => return None,
        }
        while at(i).is_some_and(blank) {
            i += 1;
        }
        if matches!(at(i), None | Some(';')) {
            continue;
        }
        let (mut name, mut value) = (String::new(), String::new());
        while at(i).is_some_and(token) {
            name.push(c[i]);
            i += 1;
        }
        if name.is_empty() || at(i) != Some('=') || at(i + 1).is_some_and(blank) {
            return None;
        }
        i += 1;
        if at(i) == Some('"') {
            i += 1;
            while at(i)? != '"' {
                if c[i] == '\\' && at(i + 1) == Some('"') {
                    i += 1;
                }
                value.push(c[i]);
                i += 1;
            }
            i += 1;
        } else {
            while !ends(i) {
                value.push(c[i]);
                i += 1;
            }
        }
        all.push((name, value));
    }
}
