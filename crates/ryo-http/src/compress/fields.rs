//! The response fields that decide whether a body may be compressed, and the
//! ones that change when it may.

use std::mem;

use bytes::{BufMut, BytesMut};

use super::accept::{Coding, trim};
use crate::api::{HeaderList, HeaderName, HeaderValue};

const VARY: HeaderName = HeaderName::from_static("vary");
const ETAG: HeaderName = HeaderName::from_static("etag");
const CONTENT_ENCODING: HeaderName = HeaderName::from_static("content-encoding");
const ACCEPT_RANGES: HeaderName = HeaderName::from_static("accept-ranges");
const ACCEPT_ENCODING: HeaderValue = HeaderValue::from_static("Accept-Encoding");

/// Digests of the body or of the representation. Each is computed over the
/// bytes as they were (RFC 9530 §2, §3; RFC 3230; RFC 1864), so a coded body
/// would contradict it.
const DIGESTS: [&str; 4] = ["content-digest", "repr-digest", "digest", "content-md5"];

/// Whether nothing in the fields forbids a content coding: no coding is
/// applied yet, no digest pins the bytes, and `Cache-Control` does not hold
/// `no-transform` (RFC 9111 §5.2.2.6).
pub(super) fn allow_coding(headers: &HeaderList) -> bool {
    headers.get("content-encoding").is_none()
        && DIGESTS.iter().all(|name| headers.get(name).is_none())
        && !headers
            .get_all("cache-control")
            .any(|v| has_directive(v.as_bytes(), b"no-transform"))
}

/// What the `Content-Type` says about the body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Media {
    /// The field is missing.
    Unstated,
    /// One media type that is worth compressing.
    Compressible,
    /// Any other: already compressed, unknown, malformed, stated twice, or an
    /// event stream.
    Other,
}

pub(super) fn media(headers: &HeaderList) -> Media {
    let mut fields = headers.get_all("content-type");
    let Some(value) = fields.next() else {
        return Media::Unstated;
    };
    if fields.next().is_none() && is_compressible(value.as_bytes()) {
        Media::Compressible
    } else {
        Media::Other
    }
}

/// `application/` types that are text, or a binary form that is not
/// compressed by itself.
const APPLICATION: [&[u8]; 17] = [
    b"ecmascript",
    b"graphql",
    b"javascript",
    b"json",
    b"json5",
    b"jsonl",
    b"ld+json",
    b"manifest+json",
    b"ndjson",
    b"rtf",
    b"sql",
    b"toml",
    b"wasm",
    b"x-javascript",
    b"x-ndjson",
    b"xml",
    b"yaml",
];

/// Whether a `Content-Type` names a media type known to shrink. A list of
/// what does, not of what does not: compressing a type nobody knows costs
/// time on every response, and most binary types are compressed already.
fn is_compressible(value: &[u8]) -> bool {
    let essence = match value.iter().position(|&b| b == b';') {
        Some(at) => trim(&value[..at]),
        None => value,
    };
    let Some(slash) = essence.iter().position(|&b| b == b'/') else {
        return false;
    };
    let (kind, subtype) = (&essence[..slash], &essence[slash + 1..]);
    let is = |name: &[u8]| subtype.eq_ignore_ascii_case(name);
    let ends = |suffix: &[u8]| {
        subtype.len() > suffix.len()
            && subtype[subtype.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
    };
    if kind.eq_ignore_ascii_case(b"text") {
        // An event stream is delivered event by event, for hours: an encoder
        // would be held all that time for a few bytes at once.
        !subtype.is_empty() && !is(b"event-stream")
    } else if ends(b"+json") || ends(b"+xml") || ends(b"+yaml") {
        // `image/svg+xml`, `application/problem+json`, `application/rss+xml`.
        true
    } else if kind.eq_ignore_ascii_case(b"application") {
        APPLICATION.iter().any(|name| is(name))
    } else if kind.eq_ignore_ascii_case(b"font") {
        // WOFF and WOFF2 are compressed; these two are not.
        is(b"ttf") || is(b"otf")
    } else if kind.eq_ignore_ascii_case(b"image") {
        is(b"bmp") || is(b"x-icon") || is(b"vnd.microsoft.icon")
    } else {
        false
    }
}

/// Whether a list of directives (RFC 9111 §5.2) holds `name`, without regard
/// to case. A comma or the name inside a quoted argument does not count.
fn has_directive(value: &[u8], name: &[u8]) -> bool {
    let mut quoted = false;
    let mut escaped = false;
    value
        .split(|&b| {
            if escaped {
                escaped = false;
            } else if quoted && b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                quoted = !quoted;
            }
            b == b',' && !quoted
        })
        .any(|member| {
            let end = member
                .iter()
                .position(|&b| b == b'=')
                .unwrap_or(member.len());
            trim(&member[..end]).eq_ignore_ascii_case(name)
        })
}

/// Marks a response whose coding was, or will be, negotiated: `Vary` names
/// `Accept-Encoding`, and a strong `ETag` becomes weak.
pub(super) fn mark_negotiated(headers: &mut HeaderList) {
    vary(headers);
    weaken(headers);
}

/// Merges `Accept-Encoding` into `Vary`, unless it is there or `*` is.
fn vary(headers: &mut HeaderList) {
    let mut total = 0;
    for value in headers.get_all(VARY.as_str()) {
        for member in value.as_bytes().split(|&b| b == b',') {
            let member = trim(member);
            if member == b"*" || member.eq_ignore_ascii_case(ACCEPT_ENCODING.as_bytes()) {
                return;
            }
        }
        total += value.as_bytes().len() + 2;
    }
    let value = if total == 0 {
        ACCEPT_ENCODING
    } else {
        let mut joined = BytesMut::with_capacity(total + ACCEPT_ENCODING.as_bytes().len());
        for value in headers.get_all(VARY.as_str()) {
            if !value.as_bytes().is_empty() {
                joined.put_slice(value.as_bytes());
                joined.put_slice(b", ");
            }
        }
        joined.put_slice(ACCEPT_ENCODING.as_bytes());
        // Values that were valid, joined by a comma, are valid.
        HeaderValue::new(joined.freeze()).unwrap_or(ACCEPT_ENCODING)
    };
    put(headers, VARY, value);
}

/// Turns every strong entity tag into its weak form (RFC 9110 §8.8.3): a
/// strong tag names one sequence of bytes, and this response has several. A
/// tag that is weak already, or is no tag, stays as it is.
fn weaken(headers: &mut HeaderList) {
    if !headers
        .get_all(ETAG.as_str())
        .any(|v| is_strong_tag(v.as_bytes()))
    {
        return;
    }
    let old = mem::take(headers);
    for (name, value) in old.iter() {
        let value = if *name == ETAG && is_strong_tag(value.as_bytes()) {
            weak(value)
        } else {
            value.clone()
        };
        add(headers, name.clone(), value);
    }
}

fn is_strong_tag(value: &[u8]) -> bool {
    matches!(value, [b'"', tag @ .., b'"'] if !tag.contains(&b'"'))
}

fn weak(tag: &HeaderValue) -> HeaderValue {
    let mut value = BytesMut::with_capacity(tag.as_bytes().len() + 2);
    value.put_slice(b"W/");
    value.put_slice(tag.as_bytes());
    // `W/` before a valid value is valid.
    HeaderValue::new(value.freeze()).unwrap_or_else(|_| tag.clone())
}

/// Names the coding applied. `Accept-Ranges` goes: a range of the coded form
/// would be answered from the uncoded one.
pub(super) fn mark_coded(headers: &mut HeaderList, coding: Coding) {
    headers.remove(&ACCEPT_RANGES);
    put(
        headers,
        CONTENT_ENCODING,
        HeaderValue::from_static(coding.token()),
    );
}

fn put(headers: &mut HeaderList, name: HeaderName, value: HeaderValue) {
    let set = headers.set(name, value);
    debug_assert!(set.is_ok(), "no field of this module is the transport's");
}

fn add(headers: &mut HeaderList, name: HeaderName, value: HeaderValue) {
    let added = headers.append(name, value);
    debug_assert!(added.is_ok(), "the field was in a list before");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(fields: &[(&'static str, &'static str)]) -> HeaderList {
        let mut l = HeaderList::new();
        for (n, v) in fields {
            l.append(HeaderName::from_static(n), HeaderValue::from_static(v))
                .unwrap();
        }
        l
    }

    #[test]
    fn media_types() {
        for yes in [
            "text/html; charset=utf-8",
            "text/plain",
            "TEXT/CSS",
            "text/html ;charset=utf-8",
            "application/json",
            "application/problem+json",
            "Application/X-NDJSON",
            "image/svg+xml",
            "application/rss+xml; charset=utf-8",
            "application/wasm",
            "font/ttf",
            "image/bmp",
        ] {
            assert!(is_compressible(yes.as_bytes()), "{yes}");
        }
        for no in [
            "",
            "text",
            "text/",
            "/json",
            "json",
            "+json",
            "application/+json",
            "text/event-stream",
            "Text/Event-Stream; charset=utf-8",
            "application/octet-stream",
            "application/zip",
            "application/gzip",
            "application/pdf",
            "image/png",
            "image/jpeg",
            "image/webp",
            "video/mp4",
            "audio/mpeg",
            "font/woff2",
            "font/woff",
            "multipart/form-data; boundary=x",
            "application/x-unheard-of",
            "json/application",
        ] {
            assert!(!is_compressible(no.as_bytes()), "{no}");
        }
        assert_eq!(media(&list(&[])), Media::Unstated);
        assert_eq!(
            media(&list(&[
                ("content-type", "text/html"),
                ("content-type", "text/plain")
            ])),
            Media::Other
        );
    }

    #[test]
    fn directives_are_found_as_whole_names_outside_quotes() {
        for yes in [
            "no-transform",
            "public, No-Transform",
            "max-age=1 ,no-transform , x",
            "x=\"a\\\"b\", no-transform",
            "no-transform=1",
        ] {
            assert!(has_directive(yes.as_bytes(), b"no-transform"), "{yes}");
        }
        for no in [
            "",
            "no-transforms",
            "x-no-transform",
            "ext=\"a, no-transform\"",
            "ext=\"a\\\", no-transform\"",
            "ext=no-transform",
        ] {
            assert!(!has_directive(no.as_bytes(), b"no-transform"), "{no}");
        }
    }

    #[test]
    fn strong_tags_are_recognised() {
        for yes in ["\"\"", "\"a\"", "\"W/x\"", "\"a b\""] {
            assert!(is_strong_tag(yes.as_bytes()), "{yes}");
        }
        for no in [
            "",
            "\"",
            "a",
            "W/\"a\"",
            "\"a",
            "a\"",
            "\"a\"b\"",
            "\"a\", \"b\"",
        ] {
            assert!(!is_strong_tag(no.as_bytes()), "{no}");
        }
    }

    #[test]
    fn weakening_keeps_every_field_and_its_place() {
        let mut l = list(&[
            ("a", "1"),
            ("etag", "\"x\""),
            ("b", "2"),
            ("etag", "W/\"y\""),
            ("etag", "\"z\""),
        ]);
        weaken(&mut l);
        let got: Vec<_> = l
            .iter()
            .map(|(n, v)| (n.as_str(), v.as_bytes().to_vec()))
            .collect();
        assert_eq!(
            got,
            [
                ("a", b"1".to_vec()),
                ("etag", b"W/\"x\"".to_vec()),
                ("b", b"2".to_vec()),
                ("etag", b"W/\"y\"".to_vec()),
                ("etag", b"W/\"z\"".to_vec()),
            ]
        );
    }

    #[test]
    fn vary_is_merged() {
        for (before, after) in [
            (&[][..], "Accept-Encoding"),
            (&[("vary", "")], "Accept-Encoding"),
            (&[("vary", "Cookie")], "Cookie, Accept-Encoding"),
            (&[("vary", "*")], "*"),
            (&[("vary", "Cookie, *")], "Cookie, *"),
            (&[("vary", "accept-encoding")], "accept-encoding"),
            (
                &[("vary", "Cookie ,ACCEPT-ENCODING")],
                "Cookie ,ACCEPT-ENCODING",
            ),
            (
                &[("vary", "Accept"), ("vary", "Cookie")],
                "Accept, Cookie, Accept-Encoding",
            ),
            (
                &[("vary", "X-Accept-Encoding")],
                "X-Accept-Encoding, Accept-Encoding",
            ),
        ] {
            let mut l = list(before);
            vary(&mut l);
            let all: Vec<_> = l.get_all("vary").map(|v| v.as_bytes().to_vec()).collect();
            assert_eq!(all, [after.as_bytes().to_vec()], "{before:?}");
        }
    }
}
