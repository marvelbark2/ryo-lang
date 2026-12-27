//! How a body is cut into parts (§15.5, §15.4; RFC 7578, RFC 2046 §5.1), rule
//! by rule. Each body is also given to the model and cut at every place
//! (`agrees`), so that a rule holds wherever chunks end.

#![forbid(unsafe_code)]

mod multipart_support;

use ryo_codec::form::{Given, MAX_PAIRS};
use ryo_codec::multipart::{BadRequest, Delimiter, MAX_HEAD, MAX_TEXT, Parser};

use multipart_support::agree::{self, agrees, reason};
use multipart_support::model::{self, Value, Wrong};

type Form = Vec<(String, Value)>;

fn text(name: &str, text: &str) -> (String, Value) {
    (name.into(), Value::Text(text.into()))
}

fn file(name: &str, filename: &str, media: &str, range: std::ops::Range<usize>) -> (String, Value) {
    let (filename, media) = (filename.into(), media.into());
    let file = Value::File {
        filename,
        media,
        range,
    };
    (name.into(), file)
}

/// Reads a body with the boundary `X`, cut in two at every place, and as
/// [`agrees`] does.
#[track_caller]
fn read(body: impl AsRef<[u8]>) -> Result<Form, BadRequest> {
    let body = body.as_ref();
    let read = agrees("X", body, &[]);
    for at in 0..=body.len() {
        let cut = agree::cut("X", body, [at]);
        match (&read, cut) {
            (Ok(form), Ok(parts)) => assert_eq!(&agree::values(&parts), form, "cut at {at}"),
            (Err(bad), Err((found, _))) => assert_eq!(reason(bad.what), found, "cut at {at}"),
            (read, cut) => panic!("{read:?}, but cut at {at} {cut:?}"),
        }
    }
    read.map_err(|bad| reason(bad.what))
}

/// A body of one text named `a`, with this between its delimiters.
fn one(content: &str) -> String {
    format!("--X\r\n{A}\r\n\r\n{content}\r\n--X--")
}

const A: &str = "Content-Disposition: form-data; name=a";

/// The media type of a file whose head has none.
const BINARY: &str = "application/octet-stream";

/// Every rule at once, in a body of my own.
#[test]
fn a_form_has_texts_and_files() {
    let body = "before\r\n--X\t \r\n\
        Content-Disposition: form-data; name=\"from\"\r\n\r\n\
        Zoë\r\nand others\r\n--X\r\n\
        content-disposition: FORM-DATA; NAME=cv; filename=\"C:\\cv\\zo\u{eb} \\\"2\\\".pdf\"\r\n\
        content-type:application/pdf\r\n\r\n\
        %PDF--X\r\n-\r\n--X--after\r\n--X\r\n";
    let at = body.find("%PDF").unwrap();
    let expected = vec![
        text("from", "Zoë\r\nand others"),
        file(
            "cv",
            "C:\\cv\\zoë \"2\".pdf",
            "application/pdf",
            at..at + 10,
        ),
    ];
    assert_eq!(read(body), Ok(expected));
}

// ── Delimiters ─────────────────────────────────────────────────────────────

#[test]
fn the_line_end_before_a_delimiter_is_not_content() {
    assert_eq!(read(one("b")), Ok(vec![text("a", "b")]));
    // Of two, one is.
    assert_eq!(read(one("b\r\n")), Ok(vec![text("a", "b\r\n")]));
    assert_eq!(read(one("\r\n")), Ok(vec![text("a", "\r\n")]));
}

/// The empty line of the head ends with the line end of the delimiter.
#[test]
fn a_content_can_be_empty_in_two_ways() {
    let short = format!("--X\r\n{A}\r\n\r\n--X--");
    assert_eq!(read(&short), Ok(vec![text("a", "")]));
    assert_eq!(read(one("")), Ok(vec![text("a", "")]));
    // For a file the range tells where, which is the same place in both.
    for end in ["--X--", "\r\n--X--"] {
        let body = format!("--X\r\n{A}; filename=b\r\n\r\n{end}");
        let at = body.len() - end.len();
        assert_eq!(read(&body), Ok(vec![file("a", "b", BINARY, at..at)]));
    }
}

#[test]
fn what_only_looks_like_a_delimiter_is_content() {
    for content in [
        "--X",
        "-\r\n--Y",
        "--Y",
        "\r\n-X",
        "b--X--",
        "b\n--X\r\n",
        "b\r--X\r\n",
        "\r",
        "\n",
        "\r\r\n\r\n\n\r",
        "\r\n--\r\n--",
        "\r\n\r\n--\r\n-",
        "\r\n --X",
        "\r\n--x",
        "\r\n- -X",
    ] {
        // Not at the very beginning, where the head's line end would count.
        let content = format!("b{content}");
        assert_eq!(read(one(&content)), Ok(vec![text("a", &content)]));
    }
    // Two line ends in a row: the second one is the delimiter's.
    let content = "b\r\n--\r\n\r";
    assert_eq!(read(one(content)), Ok(vec![text("a", content)]));
}

/// The delimiter ends the first of its two line ends.
#[test]
fn a_delimiter_begins_at_the_last_line_end_before_it() {
    let body = format!("--X\r\n{A}; filename=b\r\n\r\n12\r\r\n--X--");
    let at = body.find("12").unwrap();
    assert_eq!(read(&body), Ok(vec![file("a", "b", BINARY, at..at + 3)]));
}

#[test]
fn a_form_ends_with_two_hyphens() {
    assert_eq!(read("--X--"), Ok(vec![]));
    assert_eq!(read("\r\n--X--"), Ok(vec![]));
    // Whatever stands before the first delimiter, and behind the last.
    let around = format!(
        "--Y \u{0}\r\n\n--X--\r--X\r\n{}\r\n--X\r\n\u{0}: X",
        one("b")
    );
    assert_eq!(read(around), Ok(vec![text("a", "b")]));
    let mut binary = b"\xff\r\n-\r\n".to_vec();
    binary.extend(one("b").bytes().chain(*b"\r\n--X\r\n\xff\xff"));
    assert_eq!(read(binary), Ok(vec![text("a", "b")]));
}

#[test]
fn blanks_may_follow_a_boundary() {
    let body = format!("--X \t \r\n{A}\r\n\r\nb\r\n--X--");
    assert_eq!(read(body), Ok(vec![text("a", "b")]));
    // But not before the end of the form, nor in it.
    for line in ["--X --", "--X- -", "--X-", "--X \t-"] {
        assert_eq!(read(format!("{line}\r\n")), Err(BadRequest::Malformed));
    }
}

/// Such a line is not content: a sender chooses a boundary that nothing in
/// the form begins with.
#[test]
fn a_longer_word_than_the_boundary_is_refused() {
    for line in [
        "--XY",
        "--XX",
        "--X:",
        "--X\n",
        "--X\r\r\n",
        "--X\r",
        "--X \u{b}",
    ] {
        for body in [
            format!("{line}\r\n{A}\r\n\r\nb\r\n--X--"),
            format!("--X\r\n{A}\r\n\r\nb\r\n{line}\r\n{A}\r\n\r\nb\r\n--X--"),
        ] {
            assert_eq!(read(body), Err(BadRequest::Malformed));
        }
    }
}

#[test]
fn a_body_that_stops_before_the_form_does_is_refused() {
    let whole = one("b");
    for end in 0..whole.len() {
        assert_eq!(read(&whole[..end]), Err(BadRequest::Malformed), "{end}");
    }
    assert!(read(whole).is_ok());
    assert_eq!(read("X--"), Err(BadRequest::Malformed));
    assert_eq!(read("\n--X--"), Err(BadRequest::Malformed));
}

/// The search meets one boundary inside of another, and one that is made of
/// the bytes around it.
#[test]
fn a_boundary_can_be_of_any_kind() {
    let long = "=".repeat(70);
    for boundary in ["-", "--", "-----", "a b", "'()+_,-./:=?", "0", &long] {
        let near = &boundary[..boundary.len() - 1];
        let content = format!("\r\n-\r\n--{near}\r\n--{near}!\r\n.{boundary}--{boundary}");
        let head = format!("{A}; filename=b\r\n\r\n");
        let body = format!("--{boundary}\r\n{head}{content}\r\n--{boundary}--");
        let at = body.find(&content).unwrap();
        let expected = file("a", "b", BINARY, at..at + content.len());
        assert_eq!(agrees(boundary, body.as_bytes(), &[]), Ok(vec![expected]));
    }
}

// ── Heads, as far as the body shows them; the rest is beside their code ────

/// A delimiter does not end a head.
#[test]
fn a_head_ends_only_with_an_empty_line() {
    for body in [
        "--X\r\n--X--",
        "--X\r\n\r\n--X--",
        &format!("--X\r\n{A}\r\n--X--"),
        &format!("--X\r\n{A}\n\nb\r\n--X--"),
        &format!("--X\r\n{A}\r\n\nb\r\n--X--"),
    ] {
        assert_eq!(read(body), Err(BadRequest::Malformed));
    }
}

/// RFC 2046 §5.1.1: with a colon behind it a delimiter could be a header. A
/// reader that looks for delimiters alone would see another form then.
#[test]
fn no_line_of_a_head_begins_as_a_delimiter() {
    let bodies = |line: &str| {
        let end = "\r\n\r\nb\r\n--X--";
        [
            format!("--X\r\n{line}\r\n{A}{end}"),
            format!("--X\r\n{A}\r\n{line}{end}"),
            format!("--X\r\n{A}\r\nY: z\r\n{line}\r\nY: z{end}"),
        ]
    };
    for line in ["--X: a", "--X--: a", "--XY: a", "--X:", "--X-a: b"] {
        for body in bodies(line) {
            assert_eq!(read(&body), Err(BadRequest::Malformed), "{body}");
            // It is wrong at the end of the boundary, whatever would follow.
            let at = body.find(line).unwrap() + 2;
            let bad = agrees("X", &body.as_bytes()[..=at], &[]).unwrap_err();
            assert_eq!((bad.what, bad.at), (Wrong::Malformed, Some(at)));
        }
    }
    for line in ["--Y: a", "-X: a", "X--X: a", "--x: a", "Y: --X", "--: X"] {
        for body in bodies(line) {
            assert_eq!(read(body), Ok(vec![text("a", "b")]));
        }
    }
    // In a boundary there can be what no name has. The line goes on as a value
    // then, in which a later error does not count.
    for (boundary, line) in [
        ("X:Y z", &b"--X:Y z\xff"[..]),
        ("X: a", b"--X: a\0"),
        (":", b"--: a"),
        ("X:", b"--X:\r\n"),
        ("a:'()+_,-./=? b", b"--a:'()+_,-./=? b"),
    ] {
        let body = [b"--", boundary.as_bytes(), b"\r\nY: z\r\n", line].concat();
        let at = body.len() - line.len() + boundary.len() + 1;
        let bad = agrees(boundary, &body, &[]).unwrap_err();
        assert_eq!((bad.what, bad.at), (Wrong::Malformed, Some(at)));
    }
    let near = format!("--X:Y z\r\n{A}\r\n--X:Y: z\r\n--X:Z z\r\n\r\nb\r\n--X:Y z--");
    let form = agrees("X:Y z", near.as_bytes(), &[]);
    assert_eq!(form, Ok(vec![text("a", "b")]));
}

/// §15.5(3): what a client says is handed on, and nothing is guessed.
#[test]
fn a_media_type_is_as_the_client_wrote_it() {
    for (line, expected) in [
        ("", BINARY),
        (
            "\r\nContent-Type: IMAGE/Png ; q=\"a;b\"\t",
            "IMAGE/Png ; q=\"a;b\"",
        ),
        ("\r\nContent-Type:", ""),
        ("\r\nContent-Type: not a type", "not a type"),
        // Only spaces and tabs are blanks. What Unicode has besides belongs to
        // the value.
        ("\r\nContent-Type: \u{a0}a/b\u{3000} ", "\u{a0}a/b\u{3000}"),
    ] {
        let body = format!("--X\r\n{A}; filename=\"b.html\"{line}\r\n\r\n<p>\r\n--X--");
        let at = body.find("<p>").unwrap();
        let expected = file("a", "b.html", expected, at..at + 3);
        assert_eq!(read(body), Ok(vec![expected]));
    }
}

/// A file name makes a file, and nothing else does.
#[test]
fn a_part_without_a_file_name_is_a_text() {
    let part = |more: &str| format!("--X\r\n{A}{more}\r\n\r\nb\r\n--X--");
    let is_text = |more: &str| read(part(more)) == Ok(vec![text("a", "b")]);
    assert!(is_text("\r\nContent-Type: application/octet-stream"));
    assert!(is_text("; filename*=UTF-8''b.txt"));
    assert!(is_text("; file=\"b.txt\""));
    assert!(!is_text("; filename=b\r\nContent-Type: text/plain"));
}

/// §15.4(3): a browser sends this for a field in which nothing was chosen.
#[test]
fn a_file_without_name_and_content_is_an_empty_text() {
    let part = |name: &str, content: &str| {
        format!("--X\r\n{A}; filename={name}\r\n\r\n{content}\r\n--X--")
    };
    let head = part("\"\"", "").find("\r\n\r\n").unwrap() + 4;
    assert_eq!(read(part("\"\"", "")), Ok(vec![text("a", "")]));
    assert_eq!(
        read(part("\"\"", "").replace("\r\n\r\n\r\n", "\r\n\r\n")),
        Ok(vec![text("a", "")])
    );
    // With one of the two it is a file.
    assert_eq!(
        read(part("\"\"", "b")),
        Ok(vec![file("a", "", BINARY, head..head + 1)])
    );
    let head = head - 1;
    assert_eq!(
        read(part("b", "")),
        Ok(vec![file("a", "b", BINARY, head..head)])
    );
}

/// §15.4(5) is for the decoder to apply: here nothing is lost.
#[test]
fn parts_keep_their_order_and_their_names() {
    let part = |name: &str, more: &str, content: &str| {
        format!("--X\r\nContent-Disposition: form-data; name=\"{name}\"{more}\r\n\r\n{content}\r\n")
    };
    let body = [
        part("a", "", "1"),
        part("b.0.c", "; filename=x", "2"),
        part("a", "", "3"),
        part("", "", "4"),
        part("b.0.c", "; filename=y", ""),
        part("%61+\\\"", "", "5"),
    ];
    let form = read(body.concat() + "--X--").unwrap();
    let names: Vec<_> = form.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["a", "b.0.c", "a", "", "b.0.c", "%61+\""]);
    let files = form.iter().filter(|(_, v)| matches!(v, Value::File { .. }));
    assert_eq!(files.count(), 2);
}

// ── Texts ──────────────────────────────────────────────────────────────────

/// §15.4: the text of a part is taken as it is.
#[test]
fn a_text_is_not_changed() {
    for content in [
        "\0",
        "\u{feff}b\u{2028}\t \r\n \n",
        "a+b%20&c=d",
        "é€😀",
        "=?utf-8?q?b?=",
    ] {
        assert_eq!(read(one(content)), Ok(vec![text("a", content)]));
    }
}

#[test]
fn a_text_is_utf_8_whatever_the_client_calls_it() {
    let head = format!("--X\r\n{A}\r\nContent-Type: text/plain; charset=iso-8859-1\r\n\r\n");
    let part = |content: &[u8], end: &[u8]| [head.as_bytes(), content, end].concat();
    let end = b"\r\n--X--";
    assert_eq!(read(part("é".as_bytes(), end)), Ok(vec![text("a", "é")]));
    for broken in [
        &b"\xe9"[..],
        b"b\xff",
        b"\xc3\r\nb",
        b"\xe2\x82",
        b"\xed\xa0\x80",
        b"\xc3-",
    ] {
        assert_eq!(read(part(broken, end)), Err(BadRequest::NotUtf8));
    }
    // A file may have any bytes.
    let body = one("").replace(A, &format!("{A}; filename=b")).into_bytes();
    let at = body.len() - end.len();
    let mut body = body;
    body.splice(at..at, *b"\xff\xc3");
    assert_eq!(read(body), Ok(vec![file("a", "b", BINARY, at..at + 2)]));
}

/// The first error counts, by the byte that shows it.
#[test]
fn an_error_ends_the_reading_where_it_stands() {
    // A text that ends in a character is broken by the delimiter, or already
    // by what may become one.
    let begin = format!("--X\r\n{A}\r\n\r\n\u{e9}").into_bytes();
    let begin = &begin[..begin.len() - 1];
    assert_eq!(read(begin), Err(BadRequest::Malformed));
    assert_eq!(read([begin, b"\r"].concat()), Err(BadRequest::NotUtf8));
    // What comes later is not looked at.
    let first = |body: &[u8]| read([b"--X\r\n", body].concat()).unwrap_err();
    assert_eq!(first(b"X: \xff\r\nY\r\n"), BadRequest::NotUtf8);
    assert_eq!(first(b"Y\r\nX: \xff\r\n"), BadRequest::Malformed);
    let good = one("b");
    let after = [good.as_bytes(), b"\r\n--X\r\n\xff"].concat();
    assert_eq!(read(after), Ok(vec![text("a", "b")]));
}

/// Also by a call with nothing.
#[test]
fn a_parser_that_has_refused_a_body_says_so_again() {
    let mut parser = Parser::new(&Delimiter::of("m/f; boundary=X").unwrap());
    assert_eq!(parser.feed(b""), Ok(()));
    assert_eq!(parser.feed(b"--Xy"), Err(BadRequest::Malformed));
    for more in [&b""[..], b"\r\n--X--", b"\xff"] {
        assert_eq!(parser.feed(more), Err(BadRequest::Malformed));
    }
    assert_eq!(parser.finish(), Err(BadRequest::Malformed));
}

// ── Limits ─────────────────────────────────────────────────────────────────

/// The parser alone, in chunks of 64 KiB; and the model, which has its limits
/// from nowhere else.
#[track_caller]
fn long(body: &[u8]) -> Result<Form, BadRequest> {
    let cuts: Vec<usize> = (0..body.len()).step_by(1 << 16).collect();
    let read = agree::cut("X", body, cuts).map(|parts| agree::values(&parts));
    match (read, model::read("X", body)) {
        (Ok(read), Ok(expected)) => {
            assert!(read == expected, "a value is another one");
            Ok(read)
        }
        (Err((found, Some(chunk))), Err(bad)) => {
            assert_eq!(found, reason(bad.what));
            assert!(chunk.contains(&bad.at.unwrap()), "{chunk:?}, not {bad:?}");
            Err(found)
        }
        (read, expected) => {
            panic!(
                "{:?}, not {:?}",
                read.map(|f| f.len()),
                expected.map(|f| f.len())
            )
        }
    }
}

#[test]
fn a_form_has_ten_thousand_parts_of_any_kind() {
    assert_eq!((MAX_PAIRS, model::PARTS), (10_000, 10_000));
    let parts = |n: usize| {
        let part = |i| match i % 2 {
            0 => format!("--X\r\n{A}\r\n\r\n--"),
            _ => format!("--X\r\n{A}; filename=\"\"\r\n\r\n--"),
        };
        // Each content is empty, so the next delimiter follows at once.
        let all: String = (0..n).map(part).collect();
        all.replace("\r\n\r\n----X", "\r\n\r\n--X") + "X--"
    };
    assert_eq!(long(parts(10_000).as_bytes()).unwrap().len(), 10_000);
    // The head of the next one is not looked at.
    for body in [parts(10_001), parts(100_000)] {
        assert_eq!(long(body.as_bytes()), Err(BadRequest::TooManyParts));
    }
    let head = parts(10_000).replace("\r\n\r\n--X--", "\r\n\r\n--X\r\n\u{0}");
    assert_eq!(long(head.as_bytes()), Err(BadRequest::TooManyParts));
}

#[test]
fn a_head_has_16_kib_with_its_empty_line() {
    assert_eq!((MAX_HEAD, model::HEAD), (16 << 10, 16 << 10));
    let body = |len: usize| {
        let x = "x".repeat(len - A.len() - "\r\nX: \r\n\r\n".len());
        format!("--X\r\n{A}\r\nX: {x}\r\n\r\nb\r\n--X--")
    };
    assert_eq!(long(body(MAX_HEAD).as_bytes()), Ok(vec![text("a", "b")]));
    assert_eq!(
        long(body(MAX_HEAD + 1).as_bytes()),
        Err(BadRequest::HeadTooLong)
    );
    let cut = &body(MAX_HEAD + 1).into_bytes();
    let end = cut.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    // It shows with its last byte, whatever is still to come.
    assert_eq!(
        agrees("X", &cut[..end], &[]).unwrap_err().what,
        Wrong::HeadTooLong
    );
    assert_eq!(
        agrees("X", &cut[..end - 1], &[]).unwrap_err().what,
        Wrong::Malformed
    );
    // Many short lines are as long as one.
    let lines = format!("--X\r\n{A}\r\n{}\r\n", "X: y\r\n".repeat(MAX_HEAD / 6));
    assert_eq!(long(lines.as_bytes()), Err(BadRequest::HeadTooLong));
}

/// The names, the file names, the media types and the texts together.
#[test]
fn a_form_has_8_mib_in_memory() {
    assert_eq!((MAX_TEXT, model::TEXT), (8 << 20, 8 << 20));
    let head = "Content-Disposition: form-data; name=abc; filename=defg\r\nContent-Type: h/i";
    let begin = format!("--X\r\n{head}\r\n\r\n12345\r\n--X\r\n{A}\r\n\r\n");
    // `abc`, `defg`, `h/i` and `a`; the content of the file is not counted.
    let room = MAX_TEXT - 11;
    let mut body = begin.clone().into_bytes();
    body.resize(begin.len() + room, b'x');
    let end = b"\r\n--X--";
    let full = [&body[..], end].concat();
    assert_eq!(long(&full).unwrap().len(), 2);
    let over = [&body[..], b"x", end].concat();
    assert_eq!(long(&over), Err(BadRequest::TextTooLong));
    // What may be a delimiter is content only when it is none.
    let near = [&body[..], b"\r\n--Y"].concat();
    assert_eq!(long(&near), Err(BadRequest::TextTooLong));
    // A character that a byte too many breaks; a CR breaks it before.
    let last = body.len() - 1;
    body[last] = 0xc3;
    let broken = [&body[..], end].concat();
    assert_eq!(long(&broken), Err(BadRequest::NotUtf8));
    let broken = [&body[..], b"\r."].concat();
    assert_eq!(long(&broken), Err(BadRequest::NotUtf8));
    let over = [&body[..], b"."].concat();
    assert_eq!(long(&over), Err(BadRequest::TextTooLong));
    // Full, but for a file whose name has no room any more.
    let more = |filename: &str| {
        let part = format!(
            "\r\n--X\r\nContent-Disposition: form-data; name=\"\"; filename=\"{filename}\"\r\n\r\n"
        );
        let mut body = begin.clone().into_bytes();
        body.resize(begin.len() + room - 3, b'x');
        [&body[..], part.as_bytes(), b"b", end].concat()
    };
    assert_eq!(long(&more("123")).unwrap().len(), 3);
    assert_eq!(long(&more("1234")), Err(BadRequest::TextTooLong));
}

/// §15.5(4): but for the body as a whole a file has no limit.
#[test]
fn a_file_is_not_counted() {
    let mut body = format!("--X\r\n{A}; filename=b\r\n\r\n").into_bytes();
    let at = body.len();
    body.resize(at + MAX_TEXT + 1, 0xff);
    body.extend(b"\r\n--X--");
    let range = at..at + MAX_TEXT + 1;
    assert_eq!(long(&body), Ok(vec![file("a", "b", BINARY, range)]));
}

// ── What is shown ──────────────────────────────────────────────────────────

/// A log may have them, so nothing of the client is in them.
#[test]
fn messages_and_debug_output_have_nothing_of_the_client() {
    let head =
        "Content-Disposition: form-data; name=s3cret; filename=s3cret\r\nContent-Type: s3cret";
    let body = format!("--X\r\n{head}\r\n\r\ns3cret\r\n--X\r\n{A}\r\n\r\ns3cret");
    let mut parser = Parser::new(&Delimiter::of("m/f; boundary=X").unwrap());
    parser.feed(body.as_bytes()).unwrap();
    let shown = format!("{parser:?}");
    assert!(
        shown.contains("held: 25") && !shown.contains("s3cret"),
        "{shown}"
    );
    parser.feed(b"\r\n--X--").unwrap();
    let parts = parser.finish().unwrap();
    let shown = format!("{parts:?}");
    assert!(
        shown.contains("pairs: 2") && !shown.contains("s3cret"),
        "{shown}"
    );
    assert_eq!(parts.pairs.last("s3cret"), Some(&Given::File(0)));
    for reason in [
        BadRequest::NoBoundary,
        BadRequest::Malformed,
        BadRequest::NotUtf8,
        BadRequest::HeadTooLong,
        BadRequest::TooManyParts,
        BadRequest::TextTooLong,
    ] {
        let e: &dyn std::error::Error = &reason;
        assert!(e.to_string().starts_with("the ") || e.to_string().starts_with("a "));
    }
}
