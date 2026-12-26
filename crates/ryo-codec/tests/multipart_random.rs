//! Bodies that nobody has thought of, held against a model that was written
//! apart (`multipart_support/model.rs`), and generated forms that come back.

mod multipart_support;

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};

use multipart_support::agree::{agrees, any_input, cut, values};
use multipart_support::model::{self, Value, Wrong};

/// Failing inputs are written down as tests of their own, not in a file.
fn config(cases: u32) -> ProptestConfig {
    ProptestConfig {
        cases,
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

/// A boundary that RFC 2046 allows.
fn boundary() -> impl Strategy<Value = String> {
    prop_oneof![
        "[-X]{1,3}",
        "-{4,30}[0-9a-zA-Z]{1,30}",
        "[0-9a-zA-Z'()+_,./:=? -]{0,69}[0-9a-zA-Z'()+_,./:=?-]",
    ]
}

/// Bytes with much in them that looks like the end of a part.
fn content(boundary: &str) -> impl Strategy<Value = Vec<u8>> + use<> {
    let whole = format!("\r\n--{boundary}");
    let near: Vec<Vec<u8>> = (0..whole.len())
        .map(|n| whole.as_bytes()[..n].to_vec())
        .chain([b"--".to_vec(), b"\n".to_vec(), "é€😀".into(), vec![0]])
        .collect();
    let piece = prop_oneof![
        vec(any::<u8>(), 0..40),
        select(near),
        "[ -~é]{0,20}".prop_map(String::into_bytes)
    ];
    vec(piece, 0..12).prop_map(|pieces| pieces.concat())
}

#[derive(Clone, Debug)]
struct Part {
    name: String,
    /// The file name and the media type of a file.
    file: Option<(String, Option<String>)>,
    content: Vec<u8>,
}

/// A name, or a file name, as a browser would send it: without quotes and line
/// ends, which it writes in another way.
fn name() -> impl Strategy<Value = String> {
    prop_oneof!["[a-z.0-9]{0,8}", "[ -~é日\u{202e}\t]{0,20}"]
        .prop_map(|s| s.replace('"', "%22").trim_end_matches('\\').to_owned())
}

fn part(boundary: &str) -> impl Strategy<Value = Part> + use<> {
    let media = proptest::option::of("[a-z]{1,8}/[a-z]{1,8}(; ?[a-z]{1,5}=[a-z0-9]{1,5})?");
    (
        name(),
        proptest::option::of((name(), media)),
        content(boundary),
    )
        .prop_map(|(name, file, mut content)| {
            if file.is_none() {
                content = String::from_utf8_lossy(&content).into_owned().into_bytes();
            }
            Part {
                name,
                file,
                content,
            }
        })
}

/// A form, its parts, and places to cut it at.
fn form() -> impl Strategy<Value = (String, Vec<Part>, Vec<Index>)> {
    boundary().prop_flat_map(|boundary| {
        let parts = vec(part(&boundary), 0..8);
        (Just(boundary), parts, vec(any::<Index>(), 0..12))
    })
}

/// The body with `parts`, or `None` if a part has the delimiter in its content.
fn written(boundary: &str, parts: &[Part]) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    for part in parts {
        let end = format!("\r\n--{boundary}");
        let mut all = b"\r\n".to_vec();
        all.extend(&part.content);
        all.extend(end.as_bytes());
        let first = all.windows(end.len()).position(|w| w == end.as_bytes());
        if first != Some(all.len() - end.len()) {
            return None;
        }
        body.extend(format!("--{boundary}\r\n").as_bytes());
        body.extend(format!("Content-Disposition: form-data; name=\"{}\"", part.name).as_bytes());
        if let Some((filename, media)) = &part.file {
            body.extend(format!("; filename=\"{filename}\"").as_bytes());
            if let Some(media) = media {
                body.extend(format!("\r\nContent-Type: {media}").as_bytes());
            }
        }
        body.extend(b"\r\n\r\n");
        body.extend(&part.content);
        body.extend(b"\r\n");
    }
    body.extend(format!("--{boundary}--\r\n").as_bytes());
    Some(body)
}

fn places(cuts: &[Index], len: usize) -> Vec<usize> {
    let mut cuts: Vec<usize> = cuts.iter().map(|cut| cut.index(len + 1)).collect();
    cuts.sort_unstable();
    cuts
}

proptest! {
    #![proptest_config(config(3_000))]

    /// §15.5(1), §15.4: what is sent is what is read.
    #[test]
    fn a_form_comes_back((boundary, parts, cuts) in form()) {
        let Some(body) = written(&boundary, &parts) else {
            return Err(TestCaseError::reject("a part has the delimiter in it"));
        };
        let read = cut(&boundary, &body, places(&cuts, body.len())).unwrap();
        prop_assert_eq!(read.pairs.len(), parts.len());
        for ((name, value), part) in values(&read).into_iter().zip(&parts) {
            prop_assert_eq!(&name, &part.name);
            let value = match value {
                Value::Text(text) => (None, text.into_bytes()),
                Value::File { filename, media, range } => {
                    (Some((filename, media)), body[range].to_vec())
                }
            };
            let file = part.file.as_ref().filter(|(name, _)| !(name.is_empty() && part.content.is_empty()));
            let file = file.map(|(name, media)| {
                let media = media.as_deref().unwrap_or("application/octet-stream");
                (name.clone(), media.to_owned())
            });
            prop_assert_eq!(value, (file, part.content.clone()));
        }
    }

    /// Whatever is wrong with a body, all ways to cut it find the same.
    #[test]
    fn a_damaged_form_is_read_as_the_model_reads_it(
        (boundary, parts, cuts) in form(),
        damage in vec((any::<Index>(), 0..6_u8, any::<u8>()), 0..4),
    ) {
        let mut body = written(&boundary, &parts).unwrap_or_default();
        for (at, how, b) in damage {
            let at = at.index(body.len() + 1);
            match how {
                0 if at < body.len() => body[at] = b,
                1 if at < body.len() => { body.remove(at); }
                2 => body.insert(at, b),
                3 => body.insert(at, b"\r\n-;\"= :\\"[usize::from(b) % 9]),
                4 if b < 64 => body.truncate(at),
                // Also in a head, which no delimiter ends.
                5 => { body.splice(at..at, format!("\r\n--{boundary}").into_bytes()); }
                _ => {}
            }
        }
        let _ = agrees(&boundary, &body, &places(&cuts, body.len()));
    }
}

proptest! {
    #![proptest_config(config(20_000))]

    /// The function that `fuzz/multipart` runs.
    #[test]
    fn any_input_is_read_as_the_model_reads_it(
        input in vec(prop_oneof![3 => 0x80..0xa0_u8, 1 => any::<u8>()], 0..60),
    ) {
        any_input(&input);
    }

    /// What a `Content-Type` says too, though it is not cut.
    #[test]
    fn a_media_type_is_read_as_the_model_reads_it(
        pieces in vec(select(vec![
            "multipart/form-data", ";", ";", ";", " ", "\t", "boundary=", "boundary=", "Boundary", "=",
            "\"", "\"", "\\", "X", "a b", "x=y", "é", "*", "-_/:", "012345678901234567890123456789",
        ]), 0..12),
    ) {
        use ryo_codec::multipart::{Delimiter, Parser};
        let content_type = pieces.concat();
        let delimiter = Delimiter::of(&content_type);
        match model::boundary(&content_type) {
            None => prop_assert!(delimiter.is_err()),
            Some(boundary) => {
                let mut parser = Parser::new(&delimiter.unwrap());
                parser.feed(format!("--{boundary}--").as_bytes()).unwrap();
                prop_assert!(parser.finish().is_ok());
            }
        }
    }
}

/// The inputs reach what they are meant to: a model that refused everything
/// would agree with a parser that does.
#[test]
fn the_model_reads_and_refuses() {
    let form = b"--X\r\nContent-Disposition: form-data; name=a\r\n\r\nb\r\n--X--";
    assert_eq!(
        agrees("X", form, &[]),
        Ok(vec![("a".into(), Value::Text("b".into()))])
    );
    for (body, what, at) in [
        (&b"--X\r\nX: \xff"[..], Wrong::NotUtf8, Some(8)),
        (b"--X\r\nX\r\n", Wrong::Malformed, Some(6)),
        (b"--Xy", Wrong::Malformed, Some(3)),
        (b"--X\r\n", Wrong::Malformed, None),
        (b"--X-", Wrong::Malformed, None),
        (b"", Wrong::Malformed, None),
    ] {
        assert_eq!(
            agrees("X", body, &[1.min(body.len())]),
            Err(model::Bad { what, at })
        );
    }
}
