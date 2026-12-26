//! The layout of a document, as `ryo fmt` would write it (§29.2).
//!
//! The text goes through [`ryo_driver::fmt::layouts`] as the one file of a
//! package, and comes back as an edit of the lines that differ. So the editor
//! keeps the cursor where nothing has changed.
//!
//! Rejected: *an edit for each run of lines that differ*. That needs a
//! comparison that can cost the square of the length, and nobody reads the
//! edits. *The options of the editor*, such as the width of a tab: there is one
//! layout.

use super::message::json;
use super::position::{Position, Range};
use ryo_base::Encoding;
use ryo_driver::check::{MemoryLayer, PACKAGE_FILE};
use ryo_driver::fmt::{Layout, layouts};
use serde::Serialize;
use std::ops::Range as Span;

/// The name of the document in its package.
const BUFFER: &str = "buffer.ryo";

/// Whole lines of a text that become others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Edit {
    pub(crate) range: Range,
    pub(crate) new_text: String,
}

/// The answer to a client that has this text: a list of edits. `None` if the
/// text has errors, for then it stays as it is. The `Err` says what mistake the
/// formatter has made.
pub(crate) fn answer(text: &str, encoding: Encoding) -> Result<Option<String>, String> {
    let package: MemoryLayer = [(PACKAGE_FILE, ""), (BUFFER, text)].into_iter().collect();
    let mut all = layouts(&package).map_err(|error| error.to_string())?.files;
    match all.pop().map(|file| file.layout) {
        Some(Layout::AsItIs) => Ok(Some("[]".to_owned())),
        Some(Layout::Rewritten { new, .. }) => {
            let new = String::from_utf8(new).map_err(|error| error.to_string())?;
            Ok(Some(json(&[edit(text, &new, encoding)])))
        }
        Some(Layout::Refused(_)) => Ok(None),
        Some(Layout::Broken(why)) => Err(why),
        None => Err("the file is not there any more".to_owned()),
    }
}

/// The lines that make one text of the other: without those that both begin
/// with, and without those that both end with.
pub(crate) fn edit(old: &str, new: &str, encoding: Encoding) -> Edit {
    let (old_lines, new_lines) = (lines(old), lines(new));
    let same = |(a, b): &(&Span<usize>, &Span<usize>)| old[(*a).clone()] == new[(*b).clone()];
    let first = old_lines.iter().zip(&new_lines).take_while(same).count();
    let (old_rest, new_rest) = (&old_lines[first..], &new_lines[first..]);
    let ends = old_rest.iter().rev().zip(new_rest.iter().rev());
    let last = ends.take_while(same).count();
    let (old_rest, new_rest) = (
        &old_rest[..old_rest.len() - last],
        &new_rest[..new_rest.len() - last],
    );
    let behind = first + old_rest.len();
    let start_of = |line: usize| Position {
        line: line as u32,
        character: 0,
    };
    // The last line may have no end, so that there is no line behind it.
    let end = match old_rest.last() {
        Some(line) if behind == old_lines.len() && !old[line.clone()].ends_with(['\n', '\r']) => {
            Position {
                line: behind as u32 - 1,
                character: units(&old[line.clone()], encoding),
            }
        }
        _ => start_of(behind),
    };
    let new_text = match (new_rest.first(), new_rest.last()) {
        (Some(first), Some(last)) => new[first.start..last.end].to_owned(),
        _ => String::new(),
    };
    let start = start_of(first);
    Edit {
        range: Range { start, end },
        new_text,
    }
}

/// The lines of a text as an editor sees them, each with its end. What is
/// behind the last end is a line only if it is not empty.
fn lines(text: &str) -> Vec<Span<usize>> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0;
    for (at, &byte) in bytes.iter().enumerate() {
        if byte == b'\n' || (byte == b'\r' && bytes.get(at + 1) != Some(&b'\n')) {
            lines.push(start..at + 1);
            start = at + 1;
        }
    }
    if start < text.len() {
        lines.push(start..text.len());
    }
    lines
}

/// How long a text is in the units of the client.
fn units(text: &str, encoding: Encoding) -> u32 {
    let units = match encoding {
        Encoding::Utf8 => text.len(),
        Encoding::Utf16 => text.encode_utf16().count(),
        Encoding::Utf32 => text.chars().count(),
    };
    // No document is longer than a message.
    units as u32
}

#[cfg(test)]
mod tests {
    use super::super::sample::{PROGRAM, damaged};
    use super::{Edit, answer, edit};
    use proptest::prelude::*;
    use ryo_base::Encoding;
    use ryo_driver::check::MemoryLayer;
    use ryo_driver::fmt::{Layout, layouts};

    #[track_caller]
    fn edited(old: &str, new: &str, expected: ([u32; 4], &str)) {
        let edit = edit(old, new, Encoding::Utf16);
        let (start, end) = (edit.range.start, edit.range.end);
        let range = [start.line, start.character, end.line, end.character];
        assert_eq!((range, &*edit.new_text), expected, "{old:?} {new:?}");
        assert_eq!(applied(old, &edit, Encoding::Utf16), new);
    }

    /// The text after an edit, as an editor makes it: it goes through the
    /// characters until it is at a position.
    fn applied(old: &str, edit: &Edit, encoding: Encoding) -> String {
        let at = |line: u32, character: u32| {
            let (mut now, mut column) = (0, 0);
            for (place, one) in old.char_indices() {
                if (now, column) == (line, character) {
                    return place;
                }
                let ends = one == '\n' || (one == '\r' && !old[place + 1..].starts_with('\n'));
                if ends {
                    assert!(now < line, "the column is behind the end of its line");
                    (now, column) = (now + 1, 0);
                } else {
                    column += match encoding {
                        Encoding::Utf8 => one.len_utf8() as u32,
                        _ => one.len_utf16() as u32,
                    };
                }
            }
            assert_eq!((now, column), (line, character), "no such position");
            old.len()
        };
        let start = at(edit.range.start.line, edit.range.start.character);
        let end = at(edit.range.end.line, edit.range.end.character);
        [&old[..start], &edit.new_text, &old[end..]].concat()
    }

    #[test]
    fn an_edit_has_the_lines_that_differ() {
        edited("a\nb\nc\nd\n", "a\nB\nC\nd\n", ([1, 0, 3, 0], "B\nC\n"));
        edited("a\nb\n", "a\nb\nc\n", ([2, 0, 2, 0], "c\n"));
        edited("a\nb\n", "x\na\nb\n", ([0, 0, 0, 0], "x\n"));
        edited("a\nb\nc\n", "a\nc\n", ([1, 0, 2, 0], ""));
        edited("a\nb", "a\nb\n", ([1, 0, 1, 1], "b\n"));
        edited("a\nb\n\n\n", "a\nb\n", ([2, 0, 4, 0], ""));
        edited("", "a\n", ([0, 0, 0, 0], "a\n"));
        edited("a", "", ([0, 0, 0, 1], ""));
        // The end of a line belongs to it.
        edited("a\r\nb\r\n", "a\r\nb\n", ([1, 0, 2, 0], "b\n"));
        // What both begin with is not counted a second time from the end.
        edited("a\na\n", "a\na\na\n", ([2, 0, 2, 0], "a\n"));
        edited("a\na\na\n", "a\na\n", ([2, 0, 3, 0], ""));
        // The byte order mark is part of the first line.
        edited(
            "\u{feff}a\nb\n",
            "\u{feff}A\nb\n",
            ([0, 0, 1, 0], "\u{feff}A\n"),
        );
        edited("a\rb\rc", "a\rB\rc", ([1, 0, 2, 0], "B\r"));
        edited("a\rb\r", "a\rB\r", ([1, 0, 2, 0], "B\r"));
    }

    #[test]
    fn the_end_of_the_text_is_counted_in_the_units_of_the_client() {
        let end = |encoding| edit("x\né\u{1F600}", "x\n", encoding).range.end;
        assert_eq!(
            (end(Encoding::Utf8).line, end(Encoding::Utf8).character),
            (1, 6)
        );
        assert_eq!(
            (end(Encoding::Utf16).line, end(Encoding::Utf16).character),
            (1, 3)
        );
        let marked = edit("\u{feff}a", "", Encoding::Utf8).range.end;
        assert_eq!((marked.line, marked.character), (0, 4));
    }

    #[test]
    fn the_answer_says_what_becomes_of_the_text() {
        let of = |text| {
            answer(text, Encoding::Utf16)
                .unwrap()
                .unwrap_or("null".to_owned())
        };
        assert_eq!(of("fn a() -> int { 1 }\n"), "[]");
        assert_eq!(of("\u{feff}fn a() -> int { 1 }\n"), "[]");
        assert_eq!(of(""), "[]");
        assert_eq!(
            of("let a = 1\nfn a()->int{1}"),
            r#"[{"range":{"start":{"line":1,"character":0},"end":{"line":1,"character":14}},"newText":"fn a() -> int { 1 }\n"}]"#
        );
        // A text with errors stays as it is, and so does one with a lone CR.
        assert_eq!(of("fn a( { 1 }\n"), "null");
        assert_eq!(of("let a=1\rlet b=2\n"), "null");
        // Whether its names mean anything is nothing to the layout.
        assert_ne!(of("fn a()->Nowhere{b}\n"), "null");
    }

    /// The bytes that `ryo fmt` leaves on the disk, or `None` if it does not
    /// touch the file.
    fn formatted(text: &str) -> Option<String> {
        let toml = "[package]\nname = \"harbour\"\nedition = \"1\"\nkind = \"lib\"\n";
        let package: MemoryLayer = [("ryo.toml", toml), ("ships/a.ryo", text)]
            .into_iter()
            .collect();
        let all = layouts(&package).unwrap();
        match &all.files[0].layout {
            Layout::AsItIs => Some(text.to_owned()),
            Layout::Rewritten { new, .. } => Some(String::from_utf8(new.clone()).unwrap()),
            Layout::Refused(_) => None,
            Layout::Broken(why) => panic!("{why}"),
        }
    }

    fn compare(text: &str) {
        for encoding in [Encoding::Utf8, Encoding::Utf16] {
            let Some(formatted) = formatted(text) else {
                assert_eq!(answer(text, encoding), Ok(None), "{text}");
                continue;
            };
            let edit = edit(text, &formatted, encoding);
            assert_eq!(applied(text, &edit, encoding), formatted, "{text}");
            let expected = match text == formatted {
                true => "[]".to_owned(),
                false => serde_json::to_string(&[edit]).unwrap(),
            };
            assert_eq!(answer(text, encoding), Ok(Some(expected)), "{text}");
        }
    }

    /// The program with other blanks: this has no errors, but another layout.
    fn respaced() -> impl Strategy<Value = String> {
        let place = any::<prop::sample::Index>();
        prop::collection::vec((place, 0usize..5), 1..20).prop_map(|changes| {
            let mut text = PROGRAM.to_owned();
            for (at, how) in changes {
                let at = text.floor_char_boundary(at.index(text.len()));
                let next = |one: char| text[at..].find(one).map(|found| at + found);
                match (how, next(' '), next('\n')) {
                    (0 | 1, Some(blank), _) => text.insert_str(blank, "   "),
                    (2, _, Some(end)) => text.insert_str(end, "\n\n\n"),
                    (3, _, Some(end)) => text.insert(end, '\r'),
                    (4, _, Some(end)) => text.insert_str(end, "  \t"),
                    _ => {}
                }
            }
            text
        })
    }

    #[test]
    fn a_layout_is_that_of_the_command() {
        compare(PROGRAM);
        compare(&format!("\u{feff}{PROGRAM}"));
        compare(&PROGRAM.replace('\n', "\r\n"));
        compare(PROGRAM.trim_end());
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: ProptestConfig::default().cases / 2,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        #[test]
        fn a_damaged_program_gets_the_layout_of_the_command(text in damaged()) {
            compare(&text);
        }

        #[test]
        fn a_program_with_other_blanks_gets_the_layout_of_the_command(text in respaced()) {
            prop_assume!(formatted(&text).is_some());
            compare(&text);
        }
    }
}
