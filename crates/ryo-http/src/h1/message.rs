//! What an HTTP/1.1 request head says about the exchange, beyond the parts
//! of [`HeadParts`](crate::api::HeadParts): how its body is framed (RFC 9112
//! §6.1 to §6.3), whether the connection persists (§9.3), whether the client
//! waits for `100 Continue` (RFC 9110 §10.1.1), the authority of an
//! absolute-form target (RFC 9112 §3.2.2), and whether it is a WebSocket
//! opening handshake (RFC 6455 §4.2.1).

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha1::{Digest, Sha1};

use crate::api::{Headers, Version};

/// The elements of every field `name`: comma-separated, optional white
/// space trimmed, empty elements skipped (RFC 9110 §5.6.1).
pub(crate) fn elements<'r>(headers: Headers<'r>, name: &'r str) -> impl Iterator<Item = &'r [u8]> {
    headers.get_all(name).flat_map(|value| {
        value
            .split(|&b| b == b',')
            .map(|e| e.trim_ascii())
            .filter(|e| !e.is_empty())
    })
}

/// Whether a field `name` lists `token`, ignoring case.
pub(crate) fn lists(headers: Headers<'_>, name: &str, token: &str) -> bool {
    elements(headers, name).any(|e| e.eq_ignore_ascii_case(token.as_bytes()))
}

/// How a request's body is delimited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Framing {
    /// No body.
    None,
    /// `Content-Length`.
    Length(u64),
    /// `Transfer-Encoding: chunked`.
    Chunked,
}

/// The body's framing, or `Err` when it cannot be determined reliably,
/// which is a malformed request (RFC 9112 §6.3): `Transfer-Encoding` and
/// `Content-Length` together; `Transfer-Encoding` in HTTP/1.0; any transfer
/// coding list other than `chunked` alone (this server decodes no other
/// coding, and `chunked` must be last and appear once, §7); a
/// `Content-Length` that is not one decimal number, or a list of differing
/// ones (identical repetitions are accepted, RFC 9110 §8.6), or a list with
/// an empty element.
pub(crate) fn framing(headers: Headers<'_>, version: Version) -> Result<Framing, ()> {
    let has_te = headers.get("transfer-encoding").is_some();
    let has_cl = headers.get("content-length").is_some();
    if has_te {
        if has_cl || version == Version::Http10 {
            return Err(());
        }
        let mut codings = elements(headers, "transfer-encoding");
        return match (codings.next(), codings.next()) {
            (Some(c), None) if c.eq_ignore_ascii_case(b"chunked") => Ok(Framing::Chunked),
            _ => Err(()),
        };
    }
    if !has_cl {
        return Ok(Framing::None);
    }
    // `Content-Length` is `1*DIGIT`, not a list: only the repetitions of
    // RFC 9110 §8.6 are read as one, and an empty element (`5,`, `, 5`)
    // is refused rather than skipped.
    let mut length = None;
    for value in headers.get_all("content-length") {
        for e in value.split(|&b| b == b',') {
            let e = e.trim_ascii();
            if e.is_empty() || e.len() > 19 || !e.iter().all(u8::is_ascii_digit) {
                return Err(());
            }
            let n = e.iter().fold(0u64, |n, d| n * 10 + u64::from(d - b'0'));
            if length.is_some_and(|l| l != n) {
                return Err(());
            }
            length = Some(n);
        }
    }
    let n = length.ok_or(())?;
    Ok(if n == 0 {
        Framing::None
    } else {
        Framing::Length(n)
    })
}

/// Whether the client lets the connection persist after this exchange:
/// HTTP/1.1 unless it says `close`, HTTP/1.0 only if it says `keep-alive`
/// (RFC 9112 §9.3, and the keep-alive mechanism of RFC 2068 §19.7.1 that
/// HTTP/1.0 clients still use).
pub(crate) fn persists(headers: Headers<'_>, version: Version) -> bool {
    if lists(headers, "connection", "close") {
        return false;
    }
    match version {
        Version::Http10 => lists(headers, "connection", "keep-alive"),
        _ => true,
    }
}

/// Whether the client waits for `100 Continue` before sending its body. An
/// HTTP/1.0 client's expectation is ignored (RFC 9110 §10.1.1), as are
/// expectations this server does not know (it then serves the request as if
/// none were given).
pub(crate) fn expects_continue(headers: Headers<'_>, version: Version) -> bool {
    version != Version::Http10 && lists(headers, "expect", "100-continue")
}

/// A request target, split.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Target<'b> {
    pub(crate) path: &'b str,
    pub(crate) query: Option<&'b str>,
    /// The authority of an absolute-form target.
    pub(crate) authority: Option<&'b str>,
}

/// Splits a target: origin-form (`/path?query`), asterisk-form (`*`) or
/// absolute-form with the `http` or `https` scheme, whose authority
/// overrides `Host` and whose empty path is `/` (RFC 9112 §3.2.2, RFC 9110
/// §4.2.3). Any other form is passed on whole as the path, which
/// [`RequestHead::new`](crate::api::RequestHead::new) refuses.
pub(crate) fn target(target: &str) -> Target<'_> {
    let rest = ["http://", "https://"].iter().find_map(|scheme| {
        let head = target.get(..scheme.len())?;
        head.eq_ignore_ascii_case(scheme)
            .then(|| &target[scheme.len()..])
    });
    let (authority, origin) = match rest {
        Some(rest) => {
            let end = rest.find(['/', '?']).unwrap_or(rest.len());
            (Some(&rest[..end]), &rest[end..])
        }
        None => (None, target),
    };
    let (path, query) = match origin.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (origin, None),
    };
    let path = if authority.is_some() && path.is_empty() {
        "/"
    } else {
        path
    };
    Target {
        path,
        query,
        authority,
    }
}

/// The result of checking a WebSocket opening handshake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WebSocket<'r> {
    /// Not an upgrade to WebSocket that this driver offers: no `Upgrade:
    /// websocket` with `Connection: upgrade`, or not a `GET` in HTTP/1.1.
    /// The fields are left to the handler as any others.
    NotAsked,
    /// A valid handshake; the key as sent.
    Offer(&'r [u8]),
    /// A handshake with a missing or malformed key or version field, or a
    /// body (400, RFC 6455 §4.2.1).
    Malformed,
    /// A version other than 13 (RFC 6455 §4.4 answers 426 with the versions
    /// supported, which the contract cannot express; see the SF candidates
    /// of T-HT-03).
    Unsupported,
}

/// Checks a WebSocket opening handshake (RFC 6455 §4.2.1). Only a `GET` in
/// HTTP/1.1 is a candidate: the `Upgrade` field of an HTTP/1.0 request is
/// ignored (RFC 9110 §7.8), as is that of any other method.
pub(crate) fn websocket<'r>(
    headers: Headers<'r>,
    version: Version,
    is_get: bool,
    framing: Framing,
) -> WebSocket<'r> {
    if version != Version::Http11
        || !is_get
        || !lists(headers, "connection", "upgrade")
        || !lists(headers, "upgrade", "websocket")
    {
        return WebSocket::NotAsked;
    }
    if framing != Framing::None {
        return WebSocket::Malformed;
    }
    let mut versions = headers.get_all("sec-websocket-version");
    match (versions.next(), versions.next()) {
        (Some(v), None) if v == b"13" => {}
        (Some(v), None) if !v.is_empty() && v.iter().all(u8::is_ascii_digit) => {
            return WebSocket::Unsupported;
        }
        _ => return WebSocket::Malformed,
    }
    let mut keys = headers.get_all("sec-websocket-key");
    let (Some(key), None) = (keys.next(), keys.next()) else {
        return WebSocket::Malformed;
    };
    let mut decoded = [0u8; 32];
    match STANDARD.decode_slice(key, &mut decoded) {
        Ok(16) if key.len() == 24 => WebSocket::Offer(key),
        _ => WebSocket::Malformed,
    }
}

/// `Sec-WebSocket-Accept` for a key (RFC 6455 §4.2.2): the base64 of the
/// SHA-1 of the key and the protocol's GUID.
pub(crate) fn accept_key(key: &[u8]) -> [u8; 28] {
    const GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    let mut sha = Sha1::new();
    sha.update(key);
    sha.update(GUID);
    let digest = sha.finalize();
    let mut out = [0u8; 28];
    // A 20-byte digest is 28 base64 characters.
    let n = STANDARD
        .encode_slice(digest, &mut out)
        .expect("28 bytes hold the base64 of 20");
    debug_assert_eq!(n, 28);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::HeaderField;

    /// The sample nonce of RFC 6455 §1.3, whose accept value the RFC gives.
    const SAMPLE_NONCE: &str = "dGhlIHNhbXBsZSBub25jZQ==";

    fn with<R>(fields: &[(&str, &str)], f: impl FnOnce(Headers<'_>) -> R) -> R {
        let fields: Vec<HeaderField<'_>> = fields
            .iter()
            .map(|(n, v)| HeaderField::new(n, v.as_bytes()).unwrap())
            .collect();
        f(Headers::from_fields(&fields))
    }

    #[test]
    fn framing_follows_rfc_9112_section_6() {
        let v11 = Version::Http11;
        assert_eq!(with(&[], |h| framing(h, v11)), Ok(Framing::None));
        assert_eq!(
            with(&[("content-length", "5")], |h| framing(h, v11)),
            Ok(Framing::Length(5))
        );
        assert_eq!(
            with(&[("content-length", "0")], |h| framing(h, v11)),
            Ok(Framing::None)
        );
        assert_eq!(
            with(
                &[("content-length", "5, 5"), ("content-length", "5")],
                |h| framing(h, v11)
            ),
            Ok(Framing::Length(5))
        );
        assert_eq!(
            with(&[("content-length", "5, 6")], |h| framing(h, v11)),
            Err(())
        );
        assert_eq!(
            with(&[("content-length", "+5")], |h| framing(h, v11)),
            Err(())
        );
        assert_eq!(
            with(&[("content-length", "")], |h| framing(h, v11)),
            Err(())
        );
        for empty_element in ["5,", ", 5", "5,,5", ","] {
            assert_eq!(
                with(&[("content-length", empty_element)], |h| framing(h, v11)),
                Err(()),
                "{empty_element:?}"
            );
        }
        assert_eq!(
            with(&[("content-length", "99999999999999999999")], |h| framing(
                h, v11
            )),
            Err(())
        );
        assert_eq!(
            with(&[("transfer-encoding", "chunked")], |h| framing(h, v11)),
            Ok(Framing::Chunked)
        );
        assert_eq!(
            with(&[("transfer-encoding", "Chunked")], |h| framing(h, v11)),
            Ok(Framing::Chunked)
        );
        assert_eq!(
            with(&[("transfer-encoding", "gzip, chunked")], |h| framing(
                h, v11
            )),
            Err(())
        );
        assert_eq!(
            with(&[("transfer-encoding", "chunked, chunked")], |h| framing(
                h, v11
            )),
            Err(())
        );
        assert_eq!(
            with(&[("transfer-encoding", "gzip")], |h| framing(h, v11)),
            Err(())
        );
        assert_eq!(
            with(
                &[("transfer-encoding", "chunked"), ("content-length", "5")],
                |h| framing(h, v11)
            ),
            Err(())
        );
        assert_eq!(
            with(&[("transfer-encoding", "chunked")], |h| framing(
                h,
                Version::Http10
            )),
            Err(())
        );
    }

    #[test]
    fn persistence_and_expectations() {
        assert!(with(&[], |h| persists(h, Version::Http11)));
        assert!(!with(&[("connection", "Close")], |h| persists(
            h,
            Version::Http11
        )));
        assert!(!with(&[], |h| persists(h, Version::Http10)));
        assert!(with(&[("connection", "keep-alive")], |h| persists(
            h,
            Version::Http10
        )));
        assert!(with(&[("expect", "100-continue")], |h| expects_continue(
            h,
            Version::Http11
        )));
        assert!(!with(&[("expect", "100-continue")], |h| expects_continue(
            h,
            Version::Http10
        )));
        assert!(!with(&[("expect", "something")], |h| expects_continue(
            h,
            Version::Http11
        )));
    }

    #[test]
    fn targets_are_split() {
        assert_eq!(
            target("/a/b?x=1"),
            Target {
                path: "/a/b",
                query: Some("x=1"),
                authority: None
            }
        );
        assert_eq!(
            target("*"),
            Target {
                path: "*",
                query: None,
                authority: None
            }
        );
        assert_eq!(
            target("http://example.com:8080/p?q"),
            Target {
                path: "/p",
                query: Some("q"),
                authority: Some("example.com:8080")
            }
        );
        assert_eq!(
            target("HTTPS://example.com"),
            Target {
                path: "/",
                query: None,
                authority: Some("example.com")
            }
        );
        assert_eq!(
            target("http://example.com?q"),
            Target {
                path: "/",
                query: Some("q"),
                authority: Some("example.com")
            }
        );
        assert_eq!(
            target("example.com:443"),
            Target {
                path: "example.com:443",
                query: None,
                authority: None
            }
        );
    }

    #[test]
    fn websocket_handshakes() {
        let good = [
            ("connection", "keep-alive, Upgrade"),
            ("upgrade", "WebSocket"),
            ("sec-websocket-version", "13"),
            ("sec-websocket-key", SAMPLE_NONCE),
        ];
        let check = |fields: &[(&str, &str)], version, get, framing| {
            with(fields, |h| match websocket(h, version, get, framing) {
                WebSocket::Offer(_) => "offer",
                WebSocket::NotAsked => "not asked",
                WebSocket::Malformed => "malformed",
                WebSocket::Unsupported => "unsupported",
            })
        };
        assert_eq!(check(&good, Version::Http11, true, Framing::None), "offer");
        assert_eq!(
            check(&good, Version::Http10, true, Framing::None),
            "not asked"
        );
        assert_eq!(
            check(&good, Version::Http11, false, Framing::None),
            "not asked"
        );
        assert_eq!(
            check(&good, Version::Http11, true, Framing::Length(3)),
            "malformed"
        );
        let mut v8 = good;
        v8[2] = ("sec-websocket-version", "8");
        assert_eq!(
            check(&v8, Version::Http11, true, Framing::None),
            "unsupported"
        );
        let mut bad_key = good;
        bad_key[3] = ("sec-websocket-key", "short");
        assert_eq!(
            check(&bad_key, Version::Http11, true, Framing::None),
            "malformed"
        );
        assert_eq!(
            check(&good[..3], Version::Http11, true, Framing::None),
            "malformed"
        );
        let h2c = [("connection", "upgrade"), ("upgrade", "h2c")];
        assert_eq!(
            check(&h2c, Version::Http11, true, Framing::None),
            "not asked"
        );
    }

    #[test]
    fn the_accept_key_of_rfc_6455() {
        // The example of RFC 6455 §1.3.
        assert_eq!(
            &accept_key(SAMPLE_NONCE.as_bytes()),
            b"s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }
}
