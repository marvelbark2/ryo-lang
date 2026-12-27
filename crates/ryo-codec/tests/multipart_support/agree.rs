//! The parser held against the model, and against itself for every way of
//! cutting a body. `fuzz/multipart` runs [`any_input`] too.

use std::ops::Range;

use ryo_codec::form::Given;
use ryo_codec::multipart::{BadRequest, Delimiter, Parser, Parts};

use super::model::{self, Bad, Value, Wrong};

/// The error of the parser that is called `what` in the model.
pub fn reason(what: Wrong) -> BadRequest {
    match what {
        Wrong::HeadTooLong => BadRequest::HeadTooLong,
        Wrong::TooManyParts => BadRequest::TooManyParts,
        Wrong::TextTooLong => BadRequest::TextTooLong,
        Wrong::NotUtf8 => BadRequest::NotUtf8,
        Wrong::Malformed => BadRequest::Malformed,
    }
}

/// What the parser gives, in the words of the model.
pub fn values(parts: &Parts) -> Vec<(String, Value)> {
    let mut numbers = 0..;
    let value = |given: &Given<'_>| match given {
        Given::Text(text) => Value::Text(text.to_string()),
        Given::File(n) => {
            assert_eq!(Some(*n), numbers.next(), "files are numbered in order");
            let file = &parts.files[*n as usize];
            Value::File {
                filename: file.filename.to_string(),
                media: file.media.to_string(),
                range: file.range.start as usize..file.range.end as usize,
            }
        }
    };
    let pairs = parts.pairs.iter();
    let values: Vec<_> = pairs
        .map(|(name, given)| (name.to_owned(), given))
        .collect();
    let mut value = value;
    let values: Vec<_> = values
        .into_iter()
        .map(|(name, given)| (name, value(given)))
        .collect();
    assert_eq!(numbers.start as usize, parts.files.len());
    values
}

/// Feeds the parser with the chunks of `body` that end at `cuts` and at its
/// end. An error comes with the place of the chunk that had it, if one did.
pub fn cut(
    boundary: &str,
    body: &[u8],
    cuts: impl IntoIterator<Item = usize>,
) -> Result<Parts, (BadRequest, Option<Range<usize>>)> {
    let content_type = format!("multipart/form-data; boundary=\"{boundary}\"");
    let mut parser = Parser::new(&Delimiter::of(&content_type).unwrap());
    let mut from = 0;
    for to in cuts.into_iter().chain([body.len()]) {
        if let Err(reason) = parser.feed(&body[from..to]) {
            // It stays what it is, whatever comes then.
            assert_eq!(parser.feed(&body[to..]), Err(reason));
            assert_eq!(parser.finish(), Err(reason));
            return Err((reason, Some(from..to)));
        }
        from = to;
    }
    parser.finish().map_err(|reason| (reason, None))
}

/// The parser finds in `body` what the model does: all at once, byte by byte,
/// and cut at `cuts`, which ascend. An error has to be the same, and to come
/// with the byte that shows it.
pub fn agrees(boundary: &str, body: &[u8], cuts: &[usize]) -> Result<Vec<(String, Value)>, Bad> {
    let expected = model::read(boundary, body);
    let every: Vec<usize> = (0..body.len()).collect();
    for cuts in [&[], cuts, &every] {
        match (cut(boundary, body, cuts.iter().copied()), &expected) {
            (Ok(parts), Ok(form)) => {
                assert_eq!(&values(&parts), form);
                let mut end = 0;
                for file in &parts.files {
                    assert!(end <= file.range.start && file.range.start <= file.range.end);
                    end = file.range.end;
                }
                assert!(end <= body.len() as u64);
            }
            (Err((found, chunk)), Err(bad)) => {
                assert_eq!(found, reason(bad.what));
                match (chunk, bad.at) {
                    (Some(chunk), Some(at)) => assert!(chunk.contains(&at), "{chunk:?}, {at}"),
                    (None, None) => {}
                    (chunk, at) => panic!("it came with {chunk:?}, not with {at:?}"),
                }
            }
            (found, expected) => panic!("{found:?}, not {expected:?}"),
        }
    }
    expected
}

/// Pieces of a form, so that inputs without a plan reach deep into one. The
/// delimiter is put in the place of an empty one.
const PIECES: [&[u8]; 32] = [
    b"",
    b"--\r\n",
    b"\r\n",
    b"\r\n\r\n",
    b"Content-Disposition: form-data; name=a\r\n",
    b"Content-Disposition: form-data; name=\"b\"; filename=\"c.txt\"\r\n\r\n",
    b"content-disposition:form-data;name=d;filename=\"\"\r\n\r\n",
    b"Content-Disposition: form-data; name=e\r\n\r\n",
    b"Content-Type: text/plain\r\n",
    b"Content-Transfer-Encoding: binary\r\n",
    b"Content-Transfer-Encoding: base64\r\n",
    b"X-Other: ",
    b"--",
    b"-",
    b"\r",
    b"\n",
    b" ",
    b"\t",
    b";",
    b"; name=",
    b"; filename=\"",
    b"=",
    b"\"",
    b"\\\"",
    b"\\",
    b":",
    b"%22",
    b"\xc3\xa9",
    b"\xe2\x82",
    b"\xff",
    b"\0",
    b"\r\n--",
];

const BOUNDARIES: [&str; 8] = [
    "X",
    "-",
    "--",
    "a:b c",
    "----WebKitFormBoundary7MA4YWxkTrZu0gW",
    "=/:?,.()'+_",
    "XX--XX",
    "0123456789012345678901234567890123456789012345678901234567890123456789",
];

/// Makes a boundary, a body and its cuts out of `input` and looks whether
/// [`agrees`] holds.
pub fn any_input(input: &[u8]) {
    let Some((&[choice, cuts], rest)) = input.split_first_chunk::<2>() else {
        return;
    };
    let boundary = BOUNDARIES[usize::from(choice & 7)];
    let (cuts, rest) = rest.split_at((usize::from(cuts & 15) * 2).min(rest.len()));
    let mut body = Vec::new();
    // Half of the inputs are bodies as they are.
    for &b in rest {
        let piece = b.wrapping_sub(0x80);
        match PIECES.get(usize::from(piece)) {
            Some([]) if choice & 8 != 0 => {
                body.extend(b"\r\n--");
                body.extend(boundary.as_bytes());
            }
            Some(piece) if choice & 8 != 0 => body.extend(*piece),
            _ => body.push(b),
        }
    }
    if choice & 16 != 0 {
        body.splice(..0, [b"--", boundary.as_bytes(), b"\r\n"].concat());
    }
    let place = |b: &[u8]| usize::from(b[0]) << 8 | usize::from(*b.get(1).unwrap_or(&0));
    let mut cuts: Vec<usize> = cuts
        .chunks(2)
        .map(|b| place(b) % (body.len() + 1))
        .collect();
    cuts.sort_unstable();
    let _ = agrees(boundary, &body, &cuts);
}
