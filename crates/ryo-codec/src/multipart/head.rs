//! The headers of a part.

use super::gathered::Gathered;
use super::params::{BLANKS, in_token, parted};
use super::{BadRequest, Delimiter, MAX_HEAD};

/// Where the next byte of a head stands.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum At {
    /// At the beginning of a line.
    #[default]
    Start,
    /// In a name, after its first character.
    Name,
    /// In a character that no name has. Whether it is one at all is not known
    /// yet, and what the error is depends on that.
    Strange,
    /// Behind the colon.
    Value,
    /// Behind the CR that ends a line.
    Cr,
}

/// What a head says about its part.
#[derive(Default)]
pub(super) struct Said {
    pub(super) name: String,
    /// `None` for a text.
    pub(super) filename: Option<String>,
    /// The `Content-Type`; `None` where the head has none.
    pub(super) media: Option<String>,
}

/// The head that is being read. It holds one line at a time, whose memory
/// serves the lines of all heads of a form.
#[derive(Default)]
pub(super) struct Head {
    at: At,
    /// The bytes of the head so far.
    len: usize,
    line: Gathered,
    /// The bytes of the line in front of its colon.
    name: usize,
    /// Whether the line that says the name of the part was there.
    disposed: bool,
    said: Said,
}

impl Head {
    /// Reads on, and gives how many of `bytes` belong to the head, with what
    /// it says once it has ended. No line of it begins as `delimiter` does.
    pub(super) fn feed(
        &mut self,
        bytes: &[u8],
        delimiter: &Delimiter,
    ) -> Result<(usize, Option<Said>), BadRequest> {
        let delimiter = delimiter.line();
        let within = &bytes[..bytes.len().min(MAX_HEAD - self.len)];
        let mut taken = 0;
        while let Some(&b) = within.get(taken) {
            let rest = &within[taken..];
            taken += match self.at {
                At::Start | At::Name | At::Strange => {
                    self.in_name(b)?;
                    1
                }
                At::Value => self.in_value(rest, delimiter.len())?,
                At::Cr if b != b'\n' => return Err(BadRequest::Malformed),
                At::Cr if self.line.text().is_empty() => {
                    let head = Head {
                        line: std::mem::take(&mut self.line),
                        ..Head::default()
                    };
                    let head = std::mem::replace(self, head);
                    return match head.disposed {
                        true => Ok((taken + 1, Some(head.said))),
                        false => Err(BadRequest::Malformed),
                    };
                }
                At::Cr => {
                    self.judge()?;
                    self.line.clear();
                    self.at = At::Start;
                    1
                }
            };
            // `--X--: a` would be a header like any other. Another reader of
            // the body can see the end of the form in it, so here it is none.
            if self.line.text().as_bytes() == delimiter {
                return Err(BadRequest::Malformed);
            }
        }
        if within.len() < bytes.len() {
            return Err(BadRequest::HeadTooLong);
        }
        self.len += taken;
        Ok((taken, None))
    }

    /// The byte `b` where a name is, or its colon.
    fn in_name(&mut self, b: u8) -> Result<(), BadRequest> {
        self.at = match (self.at, b) {
            (At::Start, b'\r') => At::Cr,
            (At::Name, b':') => {
                self.name = self.line.text().len();
                At::Value
            }
            (At::Start | At::Name, _) if in_token(b) => At::Name,
            (At::Start | At::Name, 0..=0x7f) => return Err(BadRequest::Malformed),
            _ => At::Strange,
        };
        if self.at != At::Cr {
            self.line.push(&[b])?;
        }
        match self.at == At::Strange && self.line.whole().is_ok() {
            true => Err(BadRequest::Malformed),
            false => Ok(()),
        }
    }

    /// Takes the bytes of a value that `rest` begins with, or the one that
    /// ends it, and says how many. It stops where the line has `stop` bytes.
    fn in_value(&mut self, rest: &[u8], stop: usize) -> Result<usize, BadRequest> {
        let control = |b: &u8| (*b < b' ' && *b != b'\t') || *b == 0x7f;
        let most = match stop.saturating_sub(self.line.text().len()) {
            0 => rest.len(),
            more => more.min(rest.len()),
        };
        let end = rest[..most].iter().position(control).unwrap_or(most);
        self.line.push(&rest[..end])?;
        if end > 0 {
            return Ok(end);
        }
        self.line.whole()?;
        if rest[0] != b'\r' {
            return Err(BadRequest::Malformed);
        }
        self.at = At::Cr;
        Ok(1)
    }

    /// Looks at a line that is complete.
    fn judge(&mut self) -> Result<(), BadRequest> {
        let (name, value) = self.line.text().split_at(self.name);
        let value = value[1..].trim_matches(BLANKS);
        if name.eq_ignore_ascii_case("content-disposition") {
            if self.disposed {
                return Err(BadRequest::Malformed);
            }
            self.disposed = true;
            let (name, filename) = disposition(value).ok_or(BadRequest::Malformed)?;
            self.said.name = name;
            self.said.filename = filename;
        } else if name.eq_ignore_ascii_case("content-type") {
            if self.said.media.replace(value.to_owned()).is_some() {
                return Err(BadRequest::Malformed);
            }
        } else if name.eq_ignore_ascii_case("content-transfer-encoding") {
            let same = ["7bit", "8bit", "binary"];
            if !same.iter().any(|s| value.eq_ignore_ascii_case(s)) {
                return Err(BadRequest::Malformed);
            }
        }
        Ok(())
    }
}

/// The name and the file name that a `Content-Disposition` gives; `None` if it
/// is not that of a form's part.
fn disposition(value: &str) -> Option<(String, Option<String>)> {
    let (what, mut params) = parted(value);
    if !what.eq_ignore_ascii_case("form-data") {
        return None;
    }
    let (mut name, mut filename) = (None, None);
    while let Some((param, value)) = params.next().ok()? {
        let given = if param.eq_ignore_ascii_case("name") {
            &mut name
        } else if param.eq_ignore_ascii_case("filename") {
            &mut filename
        } else {
            continue;
        };
        // One that was put together has room to grow, which would stay with
        // the name of the part for as long as the form does. So it is always
        // copied (see `Gathered::into_text`).
        if given.replace(String::from(&*value)).is_some() {
            return None;
        }
    }
    Some((name?, filename))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMED: &str = "Content-Disposition: form-data; name=a\r\n";

    /// That of a body whose boundary is no line of these heads.
    fn delimiter() -> Delimiter {
        Delimiter::of("m/f; boundary=X-cut").unwrap()
    }

    /// What a head says, which has to be the same however it is cut.
    #[track_caller]
    fn read(head: &[u8]) -> Result<Said, BadRequest> {
        let whole = feed(&mut Head::default(), &[head]);
        for cut in 0..=head.len().min(300) {
            let (a, b) = head.split_at(cut);
            let same = feed(&mut Head::default(), &[a, b]);
            let show = |r: &Result<Said, BadRequest>| {
                r.as_ref()
                    .map(|s| (s.name.clone(), s.filename.clone(), s.media.clone()))
                    .map_err(|e| *e)
            };
            assert_eq!(show(&same), show(&whole), "cut at {cut}");
        }
        whole
    }

    /// Feeds pieces of which the last one ends the head, if nothing is wrong.
    fn feed(head: &mut Head, pieces: &[&[u8]]) -> Result<Said, BadRequest> {
        for piece in pieces {
            let (taken, said) = head.feed(piece, &delimiter())?;
            assert_eq!(taken, piece.len());
            if let Some(said) = said {
                return Ok(said);
            }
        }
        panic!("the head did not end");
    }

    #[track_caller]
    fn refused(head: impl AsRef<[u8]>) -> BadRequest {
        match read(head.as_ref()) {
            Ok(_) => panic!("{:?} was read", String::from_utf8_lossy(head.as_ref())),
            Err(reason) => reason,
        }
    }

    #[test]
    fn a_head_names_its_part() {
        let said = read(
            "CONTENT-disposition:\t FORM-Data ;NAME=\"a; b\"; FileName=ü.txt \t\r\n\
             content-TYPE:  text/plain; charset=utf-8\t\r\n\
             Content-Transfer-Encoding: Binary\r\n\
             X-Other:\r\n\r\n"
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(said.name, "a; b");
        assert_eq!(said.filename.as_deref(), Some("ü.txt"));
        assert_eq!(said.media.as_deref(), Some("text/plain; charset=utf-8"));
    }

    /// The defaults are for those that use them.
    #[test]
    fn what_a_head_does_not_say_is_left_open() {
        let said = read(format!("{NAMED}\r\n").as_bytes()).unwrap();
        assert_eq!((said.filename, said.media), (None, None));
        let empty = "content-disposition: form-data; name=; filename=\"\"\r\ncontent-type:\r\n\r\n";
        let said = read(empty.as_bytes()).unwrap();
        assert_eq!(said.name, "");
        assert_eq!(said.filename.as_deref(), Some(""));
        assert_eq!(said.media.as_deref(), Some(""));
    }

    /// RFC 7578 §4.2 has no `filename*`, and other names say nothing here.
    #[test]
    fn other_headers_and_parameters_do_nothing() {
        let said = read(
            b"Content-Disposition: form-data; filename*=UTF-8''x; name=a; name2=b; size=3\r\n\
              Content-ID: 1\r\nContent-ID: 2\r\nContent-Dispositio: x\r\n\r\n",
        )
        .unwrap();
        assert_eq!((said.name.as_str(), said.filename), ("a", None));
    }

    #[test]
    fn a_file_name_is_handed_on_as_it_is() {
        for (sent, expected) in [
            (r#""..\..\a/b.txt""#, r"..\..\a/b.txt"),
            (r#""C:\new\file.txt""#, r"C:\new\file.txt"),
            (r#""a\"b%22\c""#, r#"a"b%22\c"#),
            (r#""%2e%2E/%00%0D%0A%""#, "%2e%2E/%00%0D%0A%"),
            ("\"\u{202e}日本\u{85}語\"", "\u{202e}日本\u{85}語"),
            ("\"a\tb\"", "a\tb"),
            ("../../etc/passwd", "../../etc/passwd"),
        ] {
            let head = format!("Content-Disposition: form-data; name=a; filename={sent}\r\n\r\n");
            let said = read(head.as_bytes()).unwrap();
            assert_eq!(said.filename.as_deref(), Some(expected));
        }
    }

    /// `MAX_TEXT` counts the bytes of a name, so there has to be no room behind
    /// them, also where escapes were taken out.
    #[test]
    fn a_name_takes_the_memory_that_it_needs() {
        for len in [1, 20, 1_030, 4_100] {
            let name = "\\\"".repeat(len);
            let head = format!(
                "Content-Disposition: form-data; name=\"{name}\"; filename=\"{}\"\r\n\r\n",
                &name[..name.len().min(20)]
            );
            let said = feed(&mut Head::default(), &[head.as_bytes()]).unwrap();
            assert_eq!(said.name, "\"".repeat(len));
            assert_eq!(said.name.capacity(), len);
        }
    }

    #[test]
    fn a_line_has_a_name_that_is_a_token_and_a_colon() {
        for line in [
            "X-Other",
            "X Other: a",
            "X-Other : a",
            ": a",
            ":",
            "X(: a",
            "é: a",
            "X-é: a",
            "\"X\": a",
        ] {
            assert_eq!(
                refused(format!("{NAMED}{line}\r\n\r\n")),
                BadRequest::Malformed
            );
        }
    }

    /// Folding is obsolete, and a line of blanks is not empty.
    #[test]
    fn a_line_does_not_go_on_in_the_next() {
        for line in [" x", "\tx: y", " ", " X: y"] {
            assert_eq!(
                refused(format!("{NAMED}{line}\r\n\r\n")),
                BadRequest::Malformed
            );
            assert_eq!(
                refused(format!("{line}\r\n{NAMED}\r\n")),
                BadRequest::Malformed
            );
        }
    }

    #[test]
    fn a_control_character_or_half_a_line_end_is_refused() {
        for b in (0..0x20).chain([0x7f]).filter(|b| *b != b'\t') {
            let b = char::from(b);
            for head in [
                format!("{NAMED}X: a{b}b\r\n\r\n"),
                format!("{NAMED}X{b}: a\r\n\r\n"),
                format!("Content-Disposition: form-data; name=\"a{b}\"\r\n\r\n"),
            ] {
                assert_eq!(refused(head), BadRequest::Malformed);
            }
        }
        for head in ["X: a\r\r\n\r\n", "\rX: a\r\n\r\n", "\n\r\n"] {
            assert_eq!(refused(format!("{NAMED}{head}")), BadRequest::Malformed);
        }
    }

    #[test]
    fn a_disposition_is_there_once_and_is_that_of_a_form() {
        let type_twice = "Content-Type: a/b\r\ncontent-type: a/b\r\n";
        for head in [
            String::new(),
            "Content-Type: text/plain\r\n".into(),
            NAMED.repeat(2),
            "Content-Disposition: attachment; name=a\r\n".into(),
            "Content-Disposition: form-data2; name=a\r\n".into(),
            "Content-Disposition: ; name=a\r\n".into(),
            "Content-Disposition:\r\n".into(),
            "Content-Disposition: form-data\r\n".into(),
            "Content-Disposition: form-data; filename=a\r\n".into(),
            "Content-Disposition: form-data; name=a; NAME=a\r\n".into(),
            "Content-Disposition: form-data; name=a; filename=b; filename=b\r\n".into(),
            "Content-Disposition: form-data; name\r\n".into(),
            "Content-Disposition: form-data; name=\"a\r\n".into(),
            "Content-Disposition: form-data; name=a b\r\n".into(),
            "Content-Disposition: form-data; name=a; filename =b\r\n".into(),
            // Also behind what is of use.
            "Content-Disposition: form-data; name=a; x\r\n".into(),
            format!("{NAMED}{type_twice}"),
        ] {
            assert_eq!(refused(format!("{head}\r\n")), BadRequest::Malformed);
        }
    }

    /// RFC 7578 §4.7: a part is never encoded for the way.
    #[test]
    fn only_encodings_that_change_nothing_are_known() {
        for known in ["7bit", "8BIT", " binary "] {
            let head = format!("{NAMED}Content-Transfer-Encoding:{known}\r\n\r\n");
            assert!(read(head.as_bytes()).is_ok());
        }
        for other in ["base64", "quoted-printable", "", "binary; x=y", "x-binary"] {
            let head = format!("{NAMED}Content-Transfer-Encoding: {other}\r\n\r\n");
            assert_eq!(refused(head), BadRequest::Malformed);
        }
    }

    #[test]
    fn what_is_not_utf_8_is_that_wherever_it_stands() {
        for line in [
            &b"X: \xff\r\n"[..],
            b"X: a\xc3\r\n",
            b"X: a\xc3\x01",
            b"\xc3: a\r\n",
            b"X\x80: a\r\n",
            b"X\xe2\x82: a\r\n",
            b"Content-Disposition: form-data; name=a; filename=\"b\xe4.txt\"\r\n",
        ] {
            assert_eq!(refused([line, b"\r\n"].concat()), BadRequest::NotUtf8);
        }
    }

    /// The first error counts.
    #[test]
    fn the_first_byte_that_is_wrong_says_what_is() {
        assert_eq!(refused(b"X: \xff\x01\r\n\r\n"), BadRequest::NotUtf8);
        assert_eq!(refused(b"X: \x01\xff\r\n\r\n"), BadRequest::Malformed);
        assert_eq!(refused(b"X \xff: a\r\n\r\n"), BadRequest::Malformed);
        assert_eq!(refused("Xé\u{1}".as_bytes()), BadRequest::Malformed);
        assert_eq!(refused(b"X: a\r\xff"), BadRequest::Malformed);
    }

    #[test]
    fn a_head_has_its_limit_with_the_empty_line() {
        let long = |len: usize| {
            let rest = len - NAMED.len() - "X: \r\n\r\n".len();
            format!("{NAMED}X: {}\r\n\r\n", "x".repeat(rest)).into_bytes()
        };
        assert_eq!(long(MAX_HEAD).len(), MAX_HEAD);
        assert!(read(&long(MAX_HEAD)).is_ok());
        assert_eq!(refused(long(MAX_HEAD + 1)), BadRequest::HeadTooLong);
        // Whatever the first byte beyond it is.
        let mut strange = long(MAX_HEAD + 1);
        strange[MAX_HEAD] = 0xff;
        assert_eq!(refused(&strange), BadRequest::HeadTooLong);
        strange[MAX_HEAD - 1] = 0xff;
        assert_eq!(refused(&strange), BadRequest::NotUtf8);
    }

    /// The same `Head` reads one after the other.
    #[test]
    fn nothing_is_left_of_the_head_before() {
        let mut head = Head::default();
        let file =
            b"Content-Disposition: form-data; name=a; filename=b\r\nContent-Type: c/d\r\n\r\n";
        for _ in 0..2 {
            let said = feed(&mut head, &[file]).unwrap();
            assert!(said.filename.is_some() && said.media.is_some());
            let said = feed(&mut head, &[NAMED.as_bytes(), b"\r\n"]).unwrap();
            assert!(said.filename.is_none() && said.media.is_none());
        }
    }
}
