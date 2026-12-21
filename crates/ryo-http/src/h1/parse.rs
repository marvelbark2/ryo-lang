//! The HTTP/1.1 request head (RFC 9112 §2 to §5): finding its end in the
//! read buffer, then the request line and the field lines, recorded as
//! offsets into that buffer.
//!
//! Nothing is copied and nothing is allocated except the offset index,
//! which the connection keeps from one request to the next. The checks of
//! names and values themselves are [`Headers::from_packed`]'s, made once over
//! the finished index.
//!
//! [`Headers::from_packed`]: crate::api::Headers::from_packed

use crate::api::{PackedField, Version};

/// What a scan of the bytes read so far found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scan {
    /// The head ends at this offset (just past its empty line).
    Complete(usize),
    /// The end has not arrived yet; scanning resumes from this offset.
    Partial(usize),
    /// A line feed not preceded by a carriage return: the head is malformed
    /// (RFC 9112 §2.2 lets a server refuse a bare LF; this one does, so that
    /// it never frames a message differently from a stricter peer).
    BareLf,
}

/// Looks for the empty line that ends a head, from `from` on. `buf` starts
/// at the request line (blank lines before it already removed).
pub(crate) fn scan(buf: &[u8], from: usize) -> Scan {
    let start = from.min(buf.len());
    for lf in memchr::memchr_iter(b'\n', &buf[start..]) {
        let i = start + lf;
        if i == 0 || buf[i - 1] != b'\r' {
            return Scan::BareLf;
        }
        // "\r\n\r\n" ends the head; a line of its own at the very start
        // cannot occur, as blank lines were removed.
        if i >= 3 && buf[i - 3] == b'\r' && buf[i - 2] == b'\n' {
            return Scan::Complete(i + 1);
        }
    }
    // Resume at the last CR, so that a CRLF split across reads is seen whole.
    let resume = buf.len().saturating_sub(3).max(start);
    Scan::Partial(resume)
}

/// How many bytes of blank lines (`CRLF`) begin `buf`. A request may be
/// preceded by blank lines, which a server ignores (RFC 9112 §2.2). Returns
/// `None` when `buf` ends in the middle of one (a lone CR).
pub(crate) fn leading_blank_lines(buf: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i < buf.len() {
        match (buf[i], buf.get(i + 1)) {
            (b'\r', Some(b'\n')) => i += 2,
            (b'\r', None) => return None,
            _ => break,
        }
    }
    Some(i)
}

/// The request line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Line<'b> {
    pub(crate) method: &'b str,
    pub(crate) target: &'b str,
    pub(crate) version: Version,
}

/// Why a head could not be parsed, with what was read before the fault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParseError<'b> {
    /// The request line is malformed: nothing of it is offered.
    Line,
    /// The version is not HTTP/1.x (the status RFC 9110 gives is 505; the
    /// contract has only `Malformed` for it, reported as an SF candidate).
    Version { method: &'b str, target: &'b str },
    /// A field line is malformed: line folding (RFC 9112 §5.2), white space
    /// before the colon (§5.1), or no colon.
    Field(Line<'b>),
    /// More fields than the limit.
    TooManyFields(Line<'b>),
}

/// `tchar` of RFC 9110 §5.6.2.
pub(crate) fn is_tchar(b: u8) -> bool {
    matches!(b,
        b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.'
        | b'^' | b'_' | b'`' | b'|' | b'~' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z')
}

/// Parses a request line (without its CRLF): `method SP target SP
/// HTTP/d.d`, one space each, the method a token, the target visible ASCII.
pub(crate) fn request_line(line: &[u8]) -> Result<Line<'_>, ParseError<'_>> {
    let sp1 = memchr::memchr(b' ', line).ok_or(ParseError::Line)?;
    let (method, rest) = (&line[..sp1], &line[sp1 + 1..]);
    let sp2 = memchr::memchr(b' ', rest).ok_or(ParseError::Line)?;
    let (target, version) = (&rest[..sp2], &rest[sp2 + 1..]);
    if method.is_empty() || !method.iter().all(|&b| is_tchar(b)) {
        return Err(ParseError::Line);
    }
    if target.is_empty() || !target.iter().all(|&b| (0x21..=0x7e).contains(&b)) {
        return Err(ParseError::Line);
    }
    // Both are ASCII, checked above.
    let method = std::str::from_utf8(method).map_err(|_| ParseError::Line)?;
    let target = std::str::from_utf8(target).map_err(|_| ParseError::Line)?;
    let version = match version {
        [b'H', b'T', b'T', b'P', b'/', major, b'.', minor]
            if major.is_ascii_digit() && minor.is_ascii_digit() =>
        {
            match (major, minor) {
                (b'1', b'0') => Version::Http10,
                // A later minor version is processed as the highest this
                // server implements (RFC 9110 §2.5).
                (b'1', _) => Version::Http11,
                _ => return Err(ParseError::Version { method, target }),
            }
        }
        _ => return Err(ParseError::Line),
    };
    Ok(Line {
        method,
        target,
        version,
    })
}

/// The request line at the start of `buf`, if a whole one has arrived and
/// is well formed: what a refusal can offer of a head that was not read to
/// its end.
pub(crate) fn partial_line(buf: &[u8]) -> Option<Line<'_>> {
    let end = memchr::memmem::find(buf, b"\r\n")?;
    request_line(&buf[..end]).ok()
}

/// Parses a complete head: `buf` holds the request line and the field
/// lines, each ending in CRLF, then the empty line. Records the position of
/// each field in `index` (cleared first). Fields beyond `max_fields` are an
/// error, found before they are recorded.
pub(crate) fn head<'b>(
    buf: &'b [u8],
    index: &mut Vec<PackedField>,
    max_fields: u32,
) -> Result<Line<'b>, ParseError<'b>> {
    index.clear();
    let line_end = memchr::memmem::find(buf, b"\r\n").ok_or(ParseError::Line)?;
    let line = request_line(&buf[..line_end])?;
    let mut pos = line_end + 2;
    loop {
        let rest = &buf[pos..];
        let end = memchr::memmem::find(rest, b"\r\n").ok_or(ParseError::Field(line))?;
        if end == 0 {
            return Ok(line);
        }
        let field = &rest[..end];
        if matches!(field[0], b' ' | b'\t') {
            return Err(ParseError::Field(line));
        }
        let colon = memchr::memchr(b':', field).ok_or(ParseError::Field(line))?;
        if colon == 0 || matches!(field[colon - 1], b' ' | b'\t') {
            return Err(ParseError::Field(line));
        }
        if index.len() as u64 >= u64::from(max_fields) {
            return Err(ParseError::TooManyFields(line));
        }
        let mut v0 = colon + 1;
        let mut v1 = field.len();
        while v0 < v1 && matches!(field[v0], b' ' | b'\t') {
            v0 += 1;
        }
        while v1 > v0 && matches!(field[v1 - 1], b' ' | b'\t') {
            v1 -= 1;
        }
        // The head is at most `head_bytes` (a `u32`) long.
        let at = |i: usize| (pos + i) as u32;
        index.push(PackedField::new((at(0), at(colon)), (at(v0), at(v1))));
        pos += end + 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Headers;

    #[test]
    fn the_end_of_a_head_is_found_across_reads() {
        let head = b"GET / HTTP/1.1\r\nhost: a\r\n\r\nrest";
        assert_eq!(scan(head, 0), Scan::Complete(27));
        let mut from = 0;
        for cut in 1..27 {
            match scan(&head[..cut], from) {
                Scan::Partial(f) => from = f,
                other => panic!("{cut}: {other:?}"),
            }
        }
        assert_eq!(scan(&head[..27], from), Scan::Complete(27));
    }

    #[test]
    fn a_bare_line_feed_is_malformed() {
        assert_eq!(scan(b"GET / HTTP/1.1\nhost: a\n\n", 0), Scan::BareLf);
        assert_eq!(scan(b"GET / HTTP/1.1\r\nhost: a\n", 0), Scan::BareLf);
    }

    #[test]
    fn blank_lines_before_a_request_are_skipped() {
        assert_eq!(leading_blank_lines(b"\r\n\r\nGET"), Some(4));
        assert_eq!(leading_blank_lines(b"GET"), Some(0));
        assert_eq!(leading_blank_lines(b"\r\n\r"), None);
    }

    #[test]
    fn request_lines() {
        let l = request_line(b"GET /a?b HTTP/1.1").unwrap();
        assert_eq!(
            (l.method, l.target, l.version),
            ("GET", "/a?b", Version::Http11)
        );
        assert_eq!(
            request_line(b"GET / HTTP/1.0").unwrap().version,
            Version::Http10
        );
        assert_eq!(
            request_line(b"GET / HTTP/1.9").unwrap().version,
            Version::Http11
        );
        assert_eq!(
            request_line(b"GET / HTTP/2.0"),
            Err(ParseError::Version {
                method: "GET",
                target: "/"
            })
        );
        for bad in [
            &b"GET  / HTTP/1.1"[..],
            b"GET / HTTP/1.1 ",
            b"GET /",
            b"GET / HTTP/1.10",
            b"G(T / HTTP/1.1",
            b" / HTTP/1.1",
            b"GET /\x7f HTTP/1.1",
            b"GET /\xc3\xa9 HTTP/1.1",
            b"GET / http/1.1",
        ] {
            assert_eq!(request_line(bad), Err(ParseError::Line), "{bad:?}");
        }
    }

    #[test]
    fn fields_are_recorded_as_offsets_with_white_space_trimmed() {
        let buf = b"GET / HTTP/1.1\r\nHost:  a.example \r\nX-Empty:\r\nAccept:\t*/*\r\n\r\n";
        let mut index = Vec::new();
        let line = head(buf, &mut index, 100).unwrap();
        assert_eq!(line.target, "/");
        let headers = Headers::from_packed(buf, &index).unwrap();
        let fields: Vec<(&str, &[u8])> = headers.iter().map(|f| (f.name(), f.value())).collect();
        assert_eq!(
            fields,
            [
                ("Host", &b"a.example"[..]),
                ("X-Empty", b""),
                ("Accept", b"*/*")
            ]
        );
    }

    #[test]
    fn malformed_field_lines() {
        let mut index = Vec::new();
        for bad in [
            &b"GET / HTTP/1.1\r\nhost : a\r\n\r\n"[..],
            b"GET / HTTP/1.1\r\nhost: a\r\n folded\r\n\r\n",
            b"GET / HTTP/1.1\r\nno-colon\r\n\r\n",
            b"GET / HTTP/1.1\r\n: empty-name\r\n\r\n",
        ] {
            assert!(
                matches!(head(bad, &mut index, 100), Err(ParseError::Field(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn the_field_limit_is_checked_before_recording() {
        let buf = b"GET / HTTP/1.1\r\na: 1\r\nb: 2\r\nc: 3\r\n\r\n";
        let mut index = Vec::new();
        assert!(head(buf, &mut index, 3).is_ok());
        assert!(matches!(
            head(buf, &mut index, 2),
            Err(ParseError::TooManyFields(l)) if l.method == "GET"
        ));
        assert_eq!(index.len(), 2);
    }
}
