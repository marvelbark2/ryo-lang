//! A request head as decoded from one field block, collected into one
//! buffer with an index ([`ReqHead`]), and the checks of RFC 9113 §8.2 and
//! §8.3 that make a request malformed ([`Builder`]).
//!
//! A malformed request is a stream error of type `PROTOCOL_ERROR` (RFC 9113
//! §8.1.1): the stream is reset and no handler sees it. What the protocol
//! allows but the contract does not (a value with another control
//! character, a missing authority, a `Host` that contradicts it) reaches
//! the handler's `refuse` instead, as step 1 of §12.5 asks.

use crate::api::{ConnectionLimits, PackedField};

/// A byte range of [`ReqHead::buf`].
pub(crate) type Range = (u32, u32);

/// A decoded request head: pseudo-header values and fields in one buffer.
#[derive(Debug, Default)]
pub(crate) struct ReqHead {
    pub(crate) buf: Vec<u8>,
    pub(crate) fields: Vec<PackedField>,
    pub(crate) method: Option<Range>,
    pub(crate) scheme: Option<Range>,
    pub(crate) authority: Option<Range>,
    pub(crate) path: Option<Range>,
    pub(crate) protocol: Option<Range>,
    /// The field list is larger than `head_bytes` (RFC 9113 §10.5.1); what
    /// was kept is incomplete.
    pub(crate) oversized: bool,
    /// More fields than `headers`; what was kept is incomplete.
    pub(crate) too_many: bool,
    /// `content-length` is not digits, or is given twice with different
    /// values: the handler refuses the request.
    pub(crate) bad_length: bool,
}

impl ReqHead {
    /// The text at `r`, if it is UTF-8.
    pub(crate) fn text(&self, r: Option<Range>) -> Option<&str> {
        let (a, b) = r?;
        std::str::from_utf8(&self.buf[a as usize..b as usize]).ok()
    }
}

/// The request's `content-length`, as the fields give it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Declared {
    None,
    Length(u64),
    /// Not digits, or values that differ: the handler refuses the request.
    Invalid,
}

/// Collects a field block.
#[derive(Debug)]
pub(crate) struct Builder {
    head: ReqHead,
    trailers: bool,
    size: usize,
    count: usize,
    regular: bool,
    malformed: bool,
    max_size: usize,
    max_fields: usize,
    declared: Declared,
}

/// Fields that are connection-specific (RFC 9113 §8.2.2).
const CONNECTION_SPECIFIC: [&[u8]; 5] = [
    b"connection",
    b"keep-alive",
    b"proxy-connection",
    b"transfer-encoding",
    b"upgrade",
];

fn is_lower_tchar(b: u8) -> bool {
    matches!(b,
        b'a'..=b'z' | b'0'..=b'9'
        | b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.'
        | b'^' | b'_' | b'`' | b'|' | b'~')
}

impl Builder {
    /// A builder for a request's field block.
    pub(crate) fn request(limits: &ConnectionLimits) -> Builder {
        Builder {
            head: ReqHead::default(),
            trailers: false,
            size: 0,
            count: 0,
            regular: false,
            malformed: false,
            max_size: limits.head_bytes as usize,
            max_fields: limits.headers as usize,
            declared: Declared::None,
        }
    }

    /// A builder for a trailer block: checked, and its fields dropped (the
    /// contract has no trailers).
    pub(crate) fn trailers(limits: &ConnectionLimits) -> Builder {
        Builder {
            trailers: true,
            ..Builder::request(limits)
        }
    }

    /// Whether a check of RFC 9113 §8.2 or §8.3 failed.
    pub(crate) fn is_malformed(&self) -> bool {
        self.malformed
    }

    /// Takes one field.
    pub(crate) fn field(&mut self, name: &[u8], value: &[u8]) {
        self.size += name.len() + value.len() + super::hpack::ENTRY_OVERHEAD;
        if self.size > self.max_size {
            self.head.oversized = true;
        }
        if let Some(pseudo) = name.strip_prefix(b":") {
            self.pseudo(pseudo, value);
            return;
        }
        self.regular = true;
        // RFC 9113 §8.2.1: a lower-case token, and a value without NUL, CR
        // or LF and without white space at either end.
        if name.is_empty() || !name.iter().all(|&b| is_lower_tchar(b)) {
            self.malformed = true;
        }
        if value.iter().any(|&b| matches!(b, 0 | b'\r' | b'\n'))
            || value.first().is_some_and(|&b| b == b' ' || b == b'\t')
            || value.last().is_some_and(|&b| b == b' ' || b == b'\t')
        {
            self.malformed = true;
        }
        // RFC 9113 §8.2.2.
        if CONNECTION_SPECIFIC.contains(&name) {
            self.malformed = true;
        }
        if name == b"te" && !value.eq_ignore_ascii_case(b"trailers") {
            self.malformed = true;
        }
        if self.trailers {
            return;
        }
        if name == b"content-length" {
            let n = std::str::from_utf8(value)
                .ok()
                .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|v| v.parse::<u64>().ok());
            self.declared = match (self.declared, n) {
                (Declared::None, Some(n)) => Declared::Length(n),
                (Declared::Length(a), Some(b)) if a == b => Declared::Length(a),
                _ => Declared::Invalid,
            };
        }
        self.count += 1;
        if self.count > self.max_fields {
            self.head.too_many = true;
        }
        if self.head.oversized || self.head.too_many {
            return;
        }
        let buf = &mut self.head.buf;
        let n0 = buf.len() as u32;
        buf.extend_from_slice(name);
        let n1 = buf.len() as u32;
        buf.extend_from_slice(value);
        let v1 = buf.len() as u32;
        self.head.fields.push(PackedField::new((n0, n1), (n1, v1)));
    }

    fn pseudo(&mut self, name: &[u8], value: &[u8]) {
        // RFC 9113 §8.3: before every regular field, never in trailers,
        // each at most once, and only the request's.
        if self.regular || self.trailers {
            self.malformed = true;
            return;
        }
        let slot = match name {
            b"method" => &mut self.head.method,
            b"scheme" => &mut self.head.scheme,
            b"authority" => &mut self.head.authority,
            b"path" => &mut self.head.path,
            b"protocol" => &mut self.head.protocol,
            _ => {
                self.malformed = true;
                return;
            }
        };
        if slot.is_some() {
            self.malformed = true;
            return;
        }
        let buf = &mut self.head.buf;
        let a = buf.len() as u32;
        if !self.head.oversized {
            buf.extend_from_slice(value);
        }
        *slot = Some((a, buf.len() as u32));
    }

    /// The checks that need the whole block (RFC 9113 §8.3.1, RFC 8441 §4),
    /// then the head and its declared length. `None` for a malformed
    /// request.
    pub(crate) fn finish(self) -> Option<(ReqHead, Option<u64>)> {
        if self.malformed {
            return None;
        }
        let h = &self.head;
        if !h.oversized {
            let method = h.method.map(|(a, b)| &h.buf[a as usize..b as usize])?;
            if method == b"CONNECT" {
                let extended = h.protocol.is_some();
                if extended {
                    if h.scheme.is_none() || h.path.is_none() || h.authority.is_none() {
                        return None;
                    }
                } else if h.authority.is_none() || h.scheme.is_some() || h.path.is_some() {
                    return None;
                }
            } else {
                if h.protocol.is_some() || h.scheme.is_none() {
                    return None;
                }
                match h.path {
                    Some((a, b)) if b > a => {}
                    _ => return None,
                }
            }
        }
        let mut head = self.head;
        let declared = match self.declared {
            Declared::Length(n) => Some(n),
            Declared::None => None,
            Declared::Invalid => {
                head.bad_length = true;
                None
            }
        };
        Some((head, declared))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(fields: &[(&str, &str)]) -> Option<(ReqHead, Option<u64>)> {
        let mut b = Builder::request(&ConnectionLimits::default());
        for (n, v) in fields {
            b.field(n.as_bytes(), v.as_bytes());
        }
        b.finish()
    }

    const GET: [(&str, &str); 4] = [
        (":method", "GET"),
        (":scheme", "https"),
        (":authority", "example.com"),
        (":path", "/a?b"),
    ];

    #[test]
    fn a_request_is_collected_into_one_buffer() {
        let mut f = GET.to_vec();
        f.push(("content-length", "5"));
        f.push(("x-a", "1"));
        let (head, declared) = build(&f).unwrap();
        assert_eq!(head.text(head.method), Some("GET"));
        assert_eq!(head.text(head.path), Some("/a?b"));
        assert_eq!(head.fields.len(), 2);
        assert_eq!(declared, Some(5));
    }

    #[test]
    fn what_rfc_9113_calls_malformed_is_refused() {
        let cases: Vec<Vec<(&str, &str)>> = vec![
            // A pseudo-header field after a regular one, unknown, repeated,
            // or a response's.
            vec![
                (":method", "GET"),
                ("x", "1"),
                (":scheme", "https"),
                (":path", "/"),
            ],
            vec![
                (":method", "GET"),
                (":scheme", "https"),
                (":path", "/"),
                (":foo", "x"),
            ],
            vec![
                (":method", "GET"),
                (":method", "GET"),
                (":scheme", "https"),
                (":path", "/"),
            ],
            vec![
                (":status", "200"),
                (":method", "GET"),
                (":scheme", "https"),
                (":path", "/"),
            ],
            // Missing or empty pseudo-header fields.
            vec![(":scheme", "https"), (":path", "/")],
            vec![(":method", "GET"), (":path", "/")],
            vec![(":method", "GET"), (":scheme", "https"), (":path", "")],
            // A CONNECT with a path, an extended CONNECT without one.
            vec![
                (":method", "CONNECT"),
                (":authority", "a:1"),
                (":path", "/"),
            ],
            vec![
                (":method", "CONNECT"),
                (":protocol", "websocket"),
                (":authority", "a"),
            ],
        ];
        for fields in cases {
            assert!(build(&fields).is_none(), "{fields:?}");
        }
        for extra in [
            ("X-Upper", "1"),
            ("connection", "keep-alive"),
            ("te", "gzip"),
            ("x", " padded"),
            ("x", "a\r\nb"),
        ] {
            let mut f = GET.to_vec();
            f.push(extra);
            assert!(build(&f).is_none(), "{extra:?}");
        }
        let mut f = GET.to_vec();
        f.push(("te", "trailers"));
        assert!(build(&f).is_some());
    }

    #[test]
    fn limits_mark_the_head_and_keep_checking() {
        // The pseudo-header fields of `GET` count 180 bytes (RFC 9113
        // §10.5.1: name, value and 32 each).
        let limits = ConnectionLimits {
            headers: 1,
            head_bytes: 300,
            ..ConnectionLimits::default()
        };
        let mut b = Builder::request(&limits);
        for (n, v) in GET {
            b.field(n.as_bytes(), v.as_bytes());
        }
        b.field(b"a", b"1");
        b.field(b"b", b"2");
        let (head, _) = b.finish().unwrap();
        assert!(head.too_many && !head.oversized);
        assert_eq!(head.fields.len(), 1);

        let mut b = Builder::request(&limits);
        for (n, v) in GET {
            b.field(n.as_bytes(), v.as_bytes());
        }
        b.field(b"big", &[b'x'; 300]);
        b.field(b"Bad", b"1");
        assert!(b.finish().is_none(), "still checked past the limit");
    }

    #[test]
    fn differing_lengths_are_left_to_the_handler() {
        let mut f = GET.to_vec();
        f.push(("content-length", "5"));
        f.push(("content-length", "6"));
        let (head, declared) = build(&f).unwrap();
        assert_eq!(declared, None);
        assert!(head.bad_length);
        assert_eq!(head.fields.len(), 2);
    }
}
