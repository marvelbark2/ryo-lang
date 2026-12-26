//! Messages in the stream: a header, an empty line, and a body whose length
//! the header gives.
//!
//! What comes in may be anything, so nothing is taken at its word. A header
//! ends after [`HEADER`] bytes at the latest, a body of more than [`BODY`] bytes
//! is read and dropped, and the buffer for any other grows with what arrives,
//! whatever the header has announced. After a wrong header nobody knows where
//! the next one begins, so there is no going on behind it.
//!
//! Rejected: *the crate `lsp-server`*. It makes room for as many bytes as a
//! header names, reads a line of it however long it is, and gives up at the
//! first body that is no message.

use std::borrow::Cow;
use std::io::{self, BufRead, Read, Write};

/// The most bytes of a header, its line ends and the empty line included.
pub(crate) const HEADER: u64 = 8 << 10;

/// The most bytes of a body that is kept: the longest source of §1.4, also if
/// each of its bytes is written as an escape.
pub(crate) const BODY: u64 = 32 << 20;

/// What stands next in the stream.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Frame {
    /// A body.
    Body(Vec<u8>),
    /// A body that was longer than [`BODY`], and is gone.
    TooLong,
    /// The end of the stream, where a header could begin.
    End,
    /// Nothing that can be read, and why.
    Broken(Cow<'static, str>),
}

/// Reads the next frame.
pub(crate) fn read(input: &mut impl BufRead) -> Frame {
    match header(input) {
        Ok(Some(length)) => body(input, length),
        Ok(None) => Frame::End,
        Err(why) => Frame::Broken(why),
    }
}

/// Reads a header, and gives the length of the body. `None` if the stream ends
/// before it.
fn header(input: &mut impl BufRead) -> Result<Option<u64>, Cow<'static, str>> {
    let mut left = HEADER;
    let mut length = None;
    let mut line = Vec::new();
    loop {
        line.clear();
        while !line.ends_with(b"\r\n") {
            let read = input.by_ref().take(left).read_until(b'\n', &mut line);
            match read.map_err(|error| unreadable(&error))? {
                0 if left == 0 => return Err("the header of a message is too long".into()),
                0 if left == HEADER => return Ok(None),
                0 => return Err("the input ends in the header of a message".into()),
                read => left -= read as u64,
            }
        }
        line.truncate(line.len() - 2);
        if line.is_empty() {
            return match length {
                Some(length) => Ok(Some(length)),
                None => Err("the header of a message has no `Content-Length`".into()),
            };
        }
        let Some(colon) = line.iter().position(|&byte| byte == b':') else {
            return Err("a line in the header of a message has no colon".into());
        };
        let (name, value) = (&line[..colon], &line[colon + 1..]);
        if name.eq_ignore_ascii_case(b"Content-Length") {
            let Some(number) = number(value) else {
                return Err("the `Content-Length` of a message is no number".into());
            };
            if length.replace(number).is_some() {
                return Err("the header of a message has two `Content-Length`".into());
            }
        }
    }
}

/// The number that a field gives, with blanks around it. One that is larger
/// than any body can be is as good as the largest.
fn number(value: &[u8]) -> Option<u64> {
    let digits = str::from_utf8(value).ok()?.trim_matches([' ', '\t']);
    let right = !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
    right.then(|| digits.parse().unwrap_or(u64::MAX))
}

/// Reads a body of `length` bytes.
fn body(input: &mut impl BufRead, length: u64) -> Frame {
    let mut body = Vec::new();
    let mut rest = input.take(length);
    let read = if length <= BODY {
        // This asks for room as it goes, a multiple of what is there.
        rest.read_to_end(&mut body).map(|read| read as u64)
    } else {
        io::copy(&mut rest, &mut io::sink())
    };
    match read {
        Ok(read) if read < length => Frame::Broken("the input ends in a message".into()),
        Ok(_) if length <= BODY => Frame::Body(body),
        Ok(_) => Frame::TooLong,
        Err(error) => Frame::Broken(unreadable(&error)),
    }
}

fn unreadable(error: &io::Error) -> Cow<'static, str> {
    format!("the input cannot be read: {error}").into()
}

/// Writes a frame with this body, and flushes it.
pub(crate) fn write(out: &mut dyn Write, body: &str) -> io::Result<()> {
    // In one piece, which is one call of the system instead of several.
    out.write_all(format!("Content-Length: {}\r\n\r\n{body}", body.len()).as_bytes())?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::{BODY, Frame, HEADER, read, write};
    use proptest::prelude::*;
    use std::io::{self, BufRead, BufReader, Read};

    /// All frames of a stream, up to the one that ends it.
    fn frames(stream: &[u8]) -> Vec<Frame> {
        // A small buffer, so that every part of a frame can lie across its end.
        let mut input = BufReader::with_capacity(7, stream);
        let mut all = Vec::new();
        loop {
            all.push(read(&mut input));
            if matches!(all.last(), Some(Frame::End | Frame::Broken(_))) {
                return all;
            }
        }
    }

    fn body(text: &str) -> Frame {
        Frame::Body(text.as_bytes().to_vec())
    }

    #[track_caller]
    fn broken(stream: &str, why: &str) {
        let found = frames(stream.as_bytes());
        assert_eq!(found, [Frame::Broken(why.to_owned().into())], "{stream:?}");
    }

    #[test]
    fn bodies_are_read_one_after_the_other() {
        let stream = b"Content-Length: 2\r\n\r\n{}Content-Length: 0\r\n\r\n\
                       Content-Length: 5\r\n\r\n\r\n\r\n!";
        let expected = [body("{}"), body(""), body("\r\n\r\n!"), Frame::End];
        assert_eq!(frames(stream), expected);
    }

    #[test]
    fn the_name_of_the_length_has_no_case_and_other_fields_are_passed_over() {
        let stream = b"Content-Type: x; charset=utf-8\r\ncontent-LENGTH:\t 02 \r\n\
                       X\xff:\r\n: y\r\n\r\n{}";
        assert_eq!(frames(stream), [body("{}"), Frame::End]);
    }

    #[test]
    fn a_wrong_header_ends_the_stream() {
        broken(
            "nonsense\r\n\r\n",
            "a line in the header of a message has no colon",
        );
        // Nothing behind such a line has to come before that is said.
        broken(
            "nonsense\r\n",
            "a line in the header of a message has no colon",
        );
        broken("\r\n", "the header of a message has no `Content-Length`");
        broken(
            "A: 1\r\n\r\n{}",
            "the header of a message has no `Content-Length`",
        );
        broken(
            "Content-Length : 2\r\n\r\n{}",
            "the header of a message has no `Content-Length`",
        );
        for wrong in ["", "x", "-1", "+2", "2 2", "2,2", "0x2", "2.0", "٢", "2\n"] {
            broken(
                &format!("Content-Length: {wrong}\r\n\r\n{{}}"),
                "the `Content-Length` of a message is no number",
            );
        }
        broken(
            "Content-Length: 2\r\ncontent-length: 2\r\n\r\n{}",
            "the header of a message has two `Content-Length`",
        );
    }

    #[test]
    fn a_line_feed_alone_ends_no_line() {
        broken(
            "Content-Length: 2\n\n{}",
            "the input ends in the header of a message",
        );
    }

    #[test]
    fn a_header_has_a_longest_length() {
        let start = "Content-Length: 2\r\nX: ";
        let end = "\r\n\r\n";
        let long = |length: usize| "x".repeat(length - start.len() - end.len());
        let longest = format!("{start}{}{end}{{}}", long(HEADER as usize));
        assert_eq!(frames(longest.as_bytes()), [body("{}"), Frame::End]);
        let longer = format!("{start}{}{end}{{}}", long(HEADER as usize + 1));
        broken(&longer, "the header of a message is too long");
        // No end of a line is waited for.
        let mut endless = BufReader::new(io::repeat(b'x'));
        let why = "the header of a message is too long";
        assert_eq!(read(&mut endless), Frame::Broken(why.into()));
    }

    #[test]
    fn the_end_of_the_input_in_a_frame_is_no_end_between_two() {
        assert_eq!(frames(b""), [Frame::End]);
        for part in ["C", "Content-Length: 2\r\n", "Content-Length: 2\r"] {
            broken(part, "the input ends in the header of a message");
        }
        broken("Content-Length: 2\r\n\r\n{", "the input ends in a message");
        broken("Content-Length: 2\r\n\r\n", "the input ends in a message");
    }

    #[test]
    fn a_body_that_is_too_long_is_dropped_and_the_next_one_read() {
        let header = |length: u64| format!("Content-Length: {length}\r\n\r\n");
        let next = "Content-Length: 2\r\n\r\n{}";
        let long = header(BODY + 1);
        let long = long.as_bytes().chain(io::repeat(b' ').take(BODY + 1));
        let mut input = BufReader::new(long.chain(next.as_bytes()));
        assert_eq!(read(&mut input), Frame::TooLong);
        assert_eq!(read(&mut input), body("{}"));

        let longest = header(BODY);
        let longest = longest.as_bytes().chain(io::repeat(b' ').take(BODY));
        let mut input = BufReader::new(longest);
        assert!(matches!(read(&mut input), Frame::Body(body) if body.len() as u64 == BODY));
    }

    /// An input that remembers how much it was asked for at once.
    struct Asked<'a>(&'a [u8], usize);

    impl Read for Asked<'_> {
        fn read(&mut self, room: &mut [u8]) -> io::Result<usize> {
            self.1 = self.1.max(room.len());
            self.0.read(room)
        }
    }

    impl BufRead for Asked<'_> {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            Ok(self.0)
        }
        fn consume(&mut self, amount: usize) {
            self.0 = &self.0[amount..];
        }
    }

    #[test]
    fn no_room_is_made_for_what_is_only_announced() {
        let huge = "99999999999999999999999999";
        for length in [&*BODY.to_string(), "99999999999", huge] {
            let stream = format!("Content-Length: {length}\r\n\r\n{{}}");
            let mut input = Asked(stream.as_bytes(), 0);
            let why = "the input ends in a message";
            assert_eq!(read(&mut input), Frame::Broken(why.into()), "{length}");
            // The room is what it was asked to fill.
            assert!(input.1 < 1 << 16, "{length}: {}", input.1);
        }
    }

    #[test]
    fn an_input_that_fails_ends_the_stream() {
        struct Fails;
        impl Read for Fails {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("the cable is out"))
            }
        }
        let why = "the input cannot be read: the cable is out";
        let broken = || Frame::Broken(why.into());
        assert_eq!(read(&mut BufReader::new(Fails)), broken());
        let begun = b"Content-Length: 2\r\n\r\n{".chain(Fails);
        assert_eq!(read(&mut BufReader::new(begun)), broken());
    }

    #[test]
    fn what_is_written_can_be_read() {
        let mut stream = Vec::new();
        for text in ["{}", "", "{\"é\":\"\u{1F600}\"}"] {
            write(&mut stream, text).unwrap();
        }
        assert!(stream.starts_with(b"Content-Length: 2\r\n\r\n{}Content-Length: 0\r\n"));
        let expected = [
            body("{}"),
            body(""),
            body("{\"é\":\"\u{1F600}\"}"),
            Frame::End,
        ];
        assert_eq!(frames(&stream), expected);
    }

    /// What a stream holds by a model that has all of it before it: the bodies,
    /// and whether it ends as it should.
    fn modelled(mut stream: &[u8]) -> (Vec<Vec<u8>>, bool) {
        let mut bodies = Vec::new();
        while !stream.is_empty() {
            let Some(end) = stream.windows(4).position(|four| four == b"\r\n\r\n") else {
                return (bodies, false);
            };
            // `\r\n\r\n` at the start would be a header without a field.
            if end + 4 > HEADER as usize || stream.starts_with(b"\r\n") {
                return (bodies, false);
            }
            let text: String = stream[..end].iter().map(|&byte| char::from(byte)).collect();
            let mut lengths = Vec::new();
            for line in text.split("\r\n") {
                let Some((name, value)) = line.split_once(':') else {
                    return (bodies, false);
                };
                if name.eq_ignore_ascii_case("content-length") {
                    let value = value.trim_matches([' ', '\t']);
                    let digits = value.chars().all(|one| one.is_ascii_digit());
                    lengths.push(value.parse::<usize>().ok().filter(|_| digits));
                }
            }
            let [Some(length)] = lengths[..] else {
                return (bodies, false);
            };
            let rest = &stream[end + 4..];
            if rest.len() < length {
                return (bodies, false);
            }
            bodies.push(rest[..length].to_vec());
            stream = &rest[length..];
        }
        (bodies, true)
    }

    fn compare(stream: &[u8]) {
        let (bodies, whole) = modelled(stream);
        let mut found = frames(stream);
        let end = found.pop();
        let shown = String::from_utf8_lossy(stream);
        assert_eq!(end == Some(Frame::End), whole, "{shown:?}");
        let expected: Vec<Frame> = bodies.into_iter().map(Frame::Body).collect();
        assert_eq!(found, expected, "{shown:?}");
    }

    /// Streams of a few right frames.
    fn stream() -> impl Strategy<Value = Vec<u8>> {
        let field = "(Content-Type: x|X-[a-z]{0,3}:[ -~]{0,9}|:)\r\n";
        let one = (field, any::<bool>(), "[a-z\r\n:{}]{0,30}", 0usize..2);
        prop::collection::vec(one, 0..4).prop_map(|frames| {
            let mut stream = Vec::new();
            for (field, before, body, case) in frames {
                let name = ["Content-Length", "content-length"][case];
                let length = format!("{name}: {}\r\n", body.len());
                let (first, second) = if before {
                    (&field, &length)
                } else {
                    (&length, &field)
                };
                stream.extend(format!("{first}{second}\r\n{body}").into_bytes());
            }
            stream
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 2 * ProptestConfig::default().cases,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        #[test]
        fn a_stream_that_is_cut_anywhere_is_read_as_far_as_it_goes(stream in stream()) {
            for end in 0..=stream.len() {
                compare(&stream[..end]);
            }
        }

        #[test]
        fn a_stream_that_is_damaged_anywhere_is_read_as_far_as_it_goes(
            stream in stream(),
            damage in prop::collection::vec((any::<prop::sample::Index>(), 0usize..3, 0usize..8), 1..4),
        ) {
            let mut stream = stream;
            for (at, how, byte) in damage {
                let byte = b"\r\n: 09x\xff"[byte];
                let at = at.index(stream.len() + 1);
                match how {
                    0 => stream.insert(at, byte),
                    _ if at == stream.len() => {}
                    1 => stream[at] = byte,
                    _ => drop(stream.remove(at)),
                }
            }
            compare(&stream);
        }
    }
}
