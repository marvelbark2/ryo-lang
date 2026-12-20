//! Black-box tests of the line index (task T-G-06; spec §2.1(2)).
//!
//! Every expectation here comes from the specification or from a brute-force
//! model written in this file, never from the index's own arithmetic:
//!
//! - §2.1(2): a line ends at U+000A, or at U+000D followed by U+000A; a lone
//!   U+000D does not end a line (it is a compile error, which is the lexer's to
//!   report).
//! - Columns count from the start of the line in UTF-8 bytes, UTF-16 code
//!   units or Unicode scalar values, as the [`Encoding`] says.
//! - Offsets and positions outside the text are refused, never answered with
//!   a guess.
//!
//! The model (`model_*` below) is the definition above written as plainly as
//! possible: the line of an offset is the number of U+000A before it, and its
//! column is the width of the text between the line's start and the offset.

#![forbid(unsafe_code)]

use ryo_base::{Encoding, LineIndex, Position, PositionError, TextRange};

const ENCODINGS: [Encoding; 3] = [Encoding::Utf8, Encoding::Utf16, Encoding::Utf32];

// ---------------------------------------------------------------------------
// The model.
// ---------------------------------------------------------------------------

/// The width of `s` in `encoding`.
fn width(s: &str, encoding: Encoding) -> u32 {
    let n = match encoding {
        Encoding::Utf8 => s.len(),
        Encoding::Utf16 => s.encode_utf16().count(),
        Encoding::Utf32 => s.chars().count(),
    };
    u32::try_from(n).expect("test texts are small")
}

/// Offsets just past each U+000A: the starts of lines 1, 2, ….
fn model_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    starts
}

/// The position of a character boundary `offset` (§2.1(2) plus the column
/// definition above).
fn model_position(text: &str, offset: usize, encoding: Encoding) -> Position {
    let before = &text[..offset];
    let line = before.matches('\n').count();
    let start = before.rfind('\n').map_or(0, |i| i + 1);
    Position::new(
        u32::try_from(line).expect("small"),
        width(&text[start..offset], encoding),
    )
}

/// The content of each line: from its start to its terminator, where the
/// terminator is U+000A or U+000D U+000A (§2.1(2)).
fn model_line_contents(text: &str) -> Vec<TextRange> {
    let starts = model_line_starts(text);
    let mut out = Vec::new();
    for (k, &start) in starts.iter().enumerate() {
        let end = match starts.get(k + 1) {
            Some(&next) => {
                let lf = next - 1;
                if lf > start && text.as_bytes()[lf - 1] == b'\r' {
                    lf - 1
                } else {
                    lf
                }
            }
            None => text.len(),
        };
        out.push(TextRange::new(start as u32, end as u32));
    }
    out
}

/// Every character boundary of `text`, the end included.
fn boundaries(text: &str) -> Vec<usize> {
    let mut out: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    out.push(text.len());
    out
}

/// The texts every exhaustive test runs over: the edge cases the task names
/// and a deterministic pseudo-random sample over an alphabet that has every
/// UTF-8 length at both of its ends, every line-terminator shape and a mark.
fn texts() -> Vec<String> {
    let mut texts: Vec<String> = [
        "",
        "a",
        "hello",
        "a\n",
        "\n",
        "\n\n",
        "ab\ncd",
        "ab\ncd\n",
        "a\r\nb",
        "\r\n",
        "\r\n\r\n",
        "a\rb",
        "\r",
        "a\r",
        "a\r\r\nb",
        "\n\r",
        "\r\r\n\r",
        "a\nb\r\nc\rd\n",
        "café",
        "a😀b",
        "😀",
        "😀😀\n😀",
        "\u{7F}\u{80}\u{7FF}\u{800}\u{FFFF}\u{10000}\u{10FFFF}",
        "x\u{FEFF}y",
        "€\r\n𝄞\n\té",
        "let s = \"naïve 🦀\"\r\nlet t = s\n",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();

    const ALPHABET: [char; 16] = [
        'a',
        'b',
        ' ',
        '\t',
        '\n',
        '\r',
        '\u{7F}',
        '\u{80}',
        'é',
        '\u{7FF}',
        '\u{800}',
        '€',
        '\u{FFFF}',
        '\u{10000}',
        '😀',
        '\u{10FFFF}',
    ];
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    for _ in 0..200 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let len = (state >> 58) as usize; // 0..64
        let mut s = String::new();
        for _ in 0..len {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            s.push(ALPHABET[(state >> 60) as usize]);
        }
        texts.push(s);
    }
    texts
}

// ---------------------------------------------------------------------------
// Exhaustive comparison with the model.
// ---------------------------------------------------------------------------

#[test]
fn line_count_and_line_starts_follow_section_2_1_2() {
    for text in texts() {
        let index = LineIndex::new(&text);
        let starts = model_line_starts(&text);
        assert_eq!(index.line_count() as usize, starts.len(), "{text:?}");
        assert_eq!(index.len() as usize, text.len(), "{text:?}");
        assert_eq!(index.is_empty(), text.is_empty(), "{text:?}");
        for (line, &start) in starts.iter().enumerate() {
            assert_eq!(
                index.line_start(line as u32),
                Some(start as u32),
                "{text:?} line {line}"
            );
        }
        assert_eq!(index.line_start(starts.len() as u32), None, "{text:?}");
    }
}

#[test]
fn line_content_excludes_exactly_its_terminator() {
    for text in texts() {
        let index = LineIndex::new(&text);
        let contents = model_line_contents(&text);
        let starts = model_line_starts(&text);
        for (line, &content) in contents.iter().enumerate() {
            let l = line as u32;
            assert_eq!(index.line_range(l), Some(content), "{text:?} line {l}");
            let end = starts.get(line + 1).copied().unwrap_or(text.len()) as u32;
            assert_eq!(
                index.line_range_with_terminator(l),
                Some(TextRange::new(starts[line] as u32, end)),
                "{text:?} line {l}"
            );
        }
        let past = contents.len() as u32;
        assert_eq!(index.line_range(past), None);
        assert_eq!(index.line_range_with_terminator(past), None);
    }
}

#[test]
fn every_boundary_converts_to_the_model_position_and_back() {
    for text in texts() {
        let index = LineIndex::new(&text);
        for offset in boundaries(&text) {
            let o = offset as u32;
            assert!(index.is_char_boundary(o), "{text:?} @{o}");
            assert_eq!(index.floor_char_boundary(o), o, "{text:?} @{o}");
            assert_eq!(
                index.line_of(o),
                model_position(&text, offset, Encoding::Utf8).line,
                "{text:?} @{o}"
            );
            for encoding in ENCODINGS {
                let expected = model_position(&text, offset, encoding);
                assert_eq!(
                    index.position(o, encoding),
                    Ok(expected),
                    "{text:?} @{o} {encoding:?}"
                );
                assert_eq!(
                    index.offset(expected, encoding),
                    Ok(o),
                    "{text:?} {expected:?} {encoding:?}"
                );
                for to in ENCODINGS {
                    assert_eq!(
                        index.convert(expected, encoding, to),
                        Ok(model_position(&text, offset, to)),
                        "{text:?} @{o} {encoding:?} -> {to:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn offsets_inside_a_character_are_refused() {
    for text in texts() {
        let index = LineIndex::new(&text);
        let bounds = boundaries(&text);
        for offset in 0..text.len() {
            if bounds.contains(&offset) {
                continue;
            }
            let o = offset as u32;
            assert!(!index.is_char_boundary(o), "{text:?} @{o}");
            let floor = *bounds
                .iter()
                .rev()
                .find(|&&b| b < offset)
                .expect("0 is one");
            assert_eq!(index.floor_char_boundary(o), floor as u32, "{text:?} @{o}");
            for encoding in ENCODINGS {
                assert_eq!(
                    index.position(o, encoding),
                    Err(PositionError::NotCharBoundary { offset: o }),
                    "{text:?} @{o} {encoding:?}"
                );
            }
        }
    }
}

/// For each line, every column from 0 to well past its end: a column is
/// either the column of one of the line's positions (its boundaries up to and
/// including its U+000A, or the end of the text on the last line), inside a
/// character, or past the end.
#[test]
fn every_column_of_every_line_is_classified_like_the_model() {
    for text in texts() {
        let index = LineIndex::new(&text);
        let starts = model_line_starts(&text);
        for (line, &start) in starts.iter().enumerate() {
            // The line's last position: its U+000A, or the end of the text.
            let limit = starts.get(line + 1).map_or(text.len(), |&next| next - 1);
            let positions: Vec<usize> = boundaries(&text)
                .into_iter()
                .filter(|&b| b >= start && b <= limit)
                .collect();
            for encoding in ENCODINGS {
                let columns: Vec<u32> = positions
                    .iter()
                    .map(|&b| width(&text[start..b], encoding))
                    .collect();
                let last = *columns.last().expect("a line has a position");
                for column in 0..=last + 3 {
                    let p = Position::new(line as u32, column);
                    let got = index.offset(p, encoding);
                    match columns.iter().position(|&c| c == column) {
                        Some(k) => assert_eq!(got, Ok(positions[k] as u32), "{text:?} {p:?}"),
                        None if column < last => assert_eq!(
                            got,
                            Err(PositionError::InsideCharacter {
                                line: line as u32,
                                column
                            }),
                            "{text:?} {p:?} {encoding:?}"
                        ),
                        None => assert_eq!(
                            got,
                            Err(PositionError::ColumnOutOfBounds {
                                line: line as u32,
                                column
                            }),
                            "{text:?} {p:?} {encoding:?}"
                        ),
                    }
                }
            }
        }
    }
}

/// `offset_clamped` is the LSP leniency the index documents: a line past the
/// last gives the end of the text, a column past the line's content gives the
/// end of the content (before U+000D U+000A or U+000A), and a column inside a
/// character gives the start of that character.
#[test]
fn clamped_offsets_follow_the_documented_lsp_leniency() {
    for text in texts() {
        let index = LineIndex::new(&text);
        let contents = model_line_contents(&text);
        for (line, &content) in contents.iter().enumerate() {
            let s = content.start() as usize;
            let e = content.end() as usize;
            let positions: Vec<usize> = boundaries(&text)
                .into_iter()
                .filter(|&b| b >= s && b <= e)
                .collect();
            for encoding in ENCODINGS {
                let end_column = width(&text[s..e], encoding);
                for column in (0..=end_column + 2).chain([u32::MAX]) {
                    let expected = positions
                        .iter()
                        .rev()
                        .find(|&&b| width(&text[s..b], encoding) <= column)
                        .copied()
                        .expect("the line start qualifies");
                    let p = Position::new(line as u32, column);
                    assert_eq!(
                        index.offset_clamped(p, encoding),
                        expected as u32,
                        "{text:?} {p:?} {encoding:?}"
                    );
                }
            }
        }
        for encoding in ENCODINGS {
            let past = Position::new(contents.len() as u32, 0);
            assert_eq!(index.offset_clamped(past, encoding), text.len() as u32);
            let far = Position::new(u32::MAX, u32::MAX);
            assert_eq!(index.offset_clamped(far, encoding), text.len() as u32);
        }
    }
}

// ---------------------------------------------------------------------------
// The edge cases the task names, spelled out.
// ---------------------------------------------------------------------------

#[test]
fn an_empty_text_has_one_empty_line() {
    let index = LineIndex::new("");
    assert_eq!(index.line_count(), 1);
    assert_eq!(index.line_range(0), Some(TextRange::empty(0)));
    for encoding in ENCODINGS {
        assert_eq!(index.position(0, encoding), Ok(Position::new(0, 0)));
        assert_eq!(index.offset(Position::new(0, 0), encoding), Ok(0));
        assert_eq!(
            index.position(1, encoding),
            Err(PositionError::OffsetOutOfBounds { offset: 1, len: 0 })
        );
        assert_eq!(
            index.offset(Position::new(1, 0), encoding),
            Err(PositionError::LineOutOfBounds {
                line: 1,
                line_count: 1
            })
        );
        assert_eq!(
            index.offset(Position::new(0, 1), encoding),
            Err(PositionError::ColumnOutOfBounds { line: 0, column: 1 })
        );
    }
}

#[test]
fn a_text_without_a_final_terminator_ends_on_its_last_line() {
    let index = LineIndex::new("ab\ncd");
    assert_eq!(index.line_count(), 2);
    assert_eq!(index.line_range(1), Some(TextRange::new(3, 5)));
    assert_eq!(index.position(5, Encoding::Utf16), Ok(Position::new(1, 2)));
    assert_eq!(index.offset(Position::new(1, 2), Encoding::Utf16), Ok(5));
    // With a final terminator, the end of the text is the start of an empty line.
    let index = LineIndex::new("ab\ncd\n");
    assert_eq!(index.line_count(), 3);
    assert_eq!(index.position(6, Encoding::Utf16), Ok(Position::new(2, 0)));
    assert_eq!(index.line_range(2), Some(TextRange::empty(6)));
}

#[test]
fn crlf_is_one_terminator_and_not_part_of_the_content() {
    // a \r \n b
    let index = LineIndex::new("a\r\nb");
    assert_eq!(index.line_count(), 2);
    assert_eq!(index.line_range(0), Some(TextRange::new(0, 1)));
    assert_eq!(
        index.line_range_with_terminator(0),
        Some(TextRange::new(0, 3))
    );
    assert_eq!(index.position(3, Encoding::Utf16), Ok(Position::new(1, 0)));
    assert_eq!(index.line_of(3), 1);
    // The terminator's own bytes are still on line 0.
    assert_eq!(index.line_of(1), 0);
    assert_eq!(index.line_of(2), 0);
    // An LSP column past the end of the content stops before the U+000D.
    assert_eq!(
        index.offset_clamped(Position::new(0, 99), Encoding::Utf16),
        1
    );
}

#[test]
fn a_lone_carriage_return_does_not_end_a_line() {
    // §2.1(2): only U+000A and U+000D U+000A end lines.
    let index = LineIndex::new("a\rb\nc");
    assert_eq!(index.line_count(), 2);
    assert_eq!(index.line_range(0), Some(TextRange::new(0, 3)));
    assert_eq!(index.position(2, Encoding::Utf8), Ok(Position::new(0, 2)));
    assert_eq!(index.position(4, Encoding::Utf8), Ok(Position::new(1, 0)));

    let index = LineIndex::new("a\r");
    assert_eq!(index.line_count(), 1);
    assert_eq!(index.line_range(0), Some(TextRange::new(0, 2)));

    // U+000D U+000D U+000A: the first is lone (content), the pair terminates.
    let index = LineIndex::new("\r\r\nx");
    assert_eq!(index.line_count(), 2);
    assert_eq!(index.line_range(0), Some(TextRange::new(0, 1)));
    assert_eq!(index.position(3, Encoding::Utf32), Ok(Position::new(1, 0)));

    // U+000A U+000D: the U+000D starts line 1 and is its content.
    let index = LineIndex::new("\n\r");
    assert_eq!(index.line_count(), 2);
    assert_eq!(index.line_range(1), Some(TextRange::new(1, 2)));
}

#[test]
fn astral_characters_take_two_utf16_units_one_scalar_and_four_bytes() {
    // a 😀 b : bytes 0, 1..5, 5
    let index = LineIndex::new("a😀b");
    assert_eq!(index.position(5, Encoding::Utf8), Ok(Position::new(0, 5)));
    assert_eq!(index.position(5, Encoding::Utf16), Ok(Position::new(0, 3)));
    assert_eq!(index.position(5, Encoding::Utf32), Ok(Position::new(0, 2)));
    for inside in 2..5 {
        assert_eq!(
            index.position(inside, Encoding::Utf16),
            Err(PositionError::NotCharBoundary { offset: inside })
        );
    }
    // Between the two surrogates of U+1F600.
    assert_eq!(
        index.offset(Position::new(0, 2), Encoding::Utf16),
        Err(PositionError::InsideCharacter { line: 0, column: 2 })
    );
    assert_eq!(
        index.offset_clamped(Position::new(0, 2), Encoding::Utf16),
        1
    );
    assert_eq!(index.offset(Position::new(0, 3), Encoding::Utf16), Ok(5));
    assert_eq!(index.offset(Position::new(0, 2), Encoding::Utf32), Ok(5));
    assert_eq!(
        index.offset(Position::new(0, 3), Encoding::Utf8),
        Err(PositionError::InsideCharacter { line: 0, column: 3 })
    );
    // Columns start again on each line, also after CRLF.
    let index = LineIndex::new("😀😀\r\n𝄞x");
    assert_eq!(index.position(14, Encoding::Utf16), Ok(Position::new(1, 2)));
    assert_eq!(index.position(14, Encoding::Utf32), Ok(Position::new(1, 1)));
    assert_eq!(index.offset(Position::new(1, 3), Encoding::Utf16), Ok(15));
}

#[test]
fn the_end_of_the_text_is_a_position_and_past_it_is_an_error() {
    for text in ["", "abc", "abc\n", "a\r\n", "é😀"] {
        let index = LineIndex::new(text);
        let len = text.len() as u32;
        for encoding in ENCODINGS {
            let end = model_position(text, text.len(), encoding);
            assert_eq!(index.position(len, encoding), Ok(end), "{text:?}");
            assert_eq!(index.offset(end, encoding), Ok(len), "{text:?}");
            for past in [len + 1, len + 100, u32::MAX] {
                assert_eq!(
                    index.position(past, encoding),
                    Err(PositionError::OffsetOutOfBounds { offset: past, len }),
                    "{text:?} @{past}"
                );
            }
        }
        // Past the end, an offset counts as on the last line, and floors to the end.
        assert_eq!(index.line_of(len + 7), index.line_count() - 1);
        assert_eq!(index.floor_char_boundary(len + 7), len);
        assert!(!index.is_char_boundary(len + 1));
    }
}

#[test]
fn huge_lines_and_columns_are_refused_without_panicking() {
    let index = LineIndex::new("ab\n😀");
    for encoding in ENCODINGS {
        assert_eq!(
            index.offset(Position::new(2, 0), encoding),
            Err(PositionError::LineOutOfBounds {
                line: 2,
                line_count: 2
            })
        );
        assert_eq!(
            index.offset(Position::new(u32::MAX, 0), encoding),
            Err(PositionError::LineOutOfBounds {
                line: u32::MAX,
                line_count: 2
            })
        );
        for line in 0..2 {
            assert_eq!(
                index.offset(Position::new(line, u32::MAX), encoding),
                Err(PositionError::ColumnOutOfBounds {
                    line,
                    column: u32::MAX
                })
            );
        }
        assert!(
            index
                .convert(Position::new(9, 9), encoding, Encoding::Utf8)
                .is_err()
        );
    }
}

// ---------------------------------------------------------------------------
// The tests of the 0.1 editor server's UTF-16 index, carried over (plan:
// "line index with UTF-16 mapping, carried from the editor server").
// ---------------------------------------------------------------------------

#[test]
fn carried_from_0_1_single_and_multi_line() {
    let index = LineIndex::new("hello");
    for (offset, column) in [(0, 0), (3, 3), (5, 5)] {
        assert_eq!(
            index.position(offset, Encoding::Utf16),
            Ok(Position::new(0, column))
        );
    }
    let index = LineIndex::new("abc\ndef\nghi");
    for (offset, line, column) in [(0, 0, 0), (3, 0, 3), (4, 1, 0), (7, 1, 3), (8, 2, 0)] {
        assert_eq!(
            index.position(offset, Encoding::Utf16),
            Ok(Position::new(line, column))
        );
    }
    for (line, column, offset) in [(0, 0, 0), (1, 0, 4), (2, 2, 10)] {
        assert_eq!(
            index.offset(Position::new(line, column), Encoding::Utf16),
            Ok(offset)
        );
    }
}

#[test]
fn carried_from_0_1_round_trip_and_utf16() {
    let index = LineIndex::new("let x = 10\nlet y = 20\nlet z = 30");
    for p in [
        Position::new(0, 0),
        Position::new(0, 4),
        Position::new(1, 0),
        Position::new(2, 6),
    ] {
        let offset = index.offset(p, Encoding::Utf16).expect("in range");
        assert_eq!(index.position(offset, Encoding::Utf16), Ok(p));
    }
    // 'é' is two bytes and one UTF-16 unit.
    let index = LineIndex::new("café");
    assert_eq!(index.position(3, Encoding::Utf16), Ok(Position::new(0, 3)));
    assert_eq!(index.position(5, Encoding::Utf16), Ok(Position::new(0, 4)));
    // A span's two ends.
    let index = LineIndex::new("abc\ndef");
    assert_eq!(index.position(4, Encoding::Utf16), Ok(Position::new(1, 0)));
    assert_eq!(index.position(7, Encoding::Utf16), Ok(Position::new(1, 3)));
}

#[test]
fn a_large_text_indexes_every_line() {
    // 100,000 lines alternating LF and CRLF, with a non-ASCII character on
    // every third line, checked at every line start and line end.
    let mut text = String::new();
    for i in 0..100_000u32 {
        if i % 3 == 0 {
            text.push('é');
        }
        text.push_str("ab");
        text.push_str(if i % 2 == 0 { "\n" } else { "\r\n" });
    }
    let index = LineIndex::new(&text);
    let contents = model_line_contents(&text);
    assert_eq!(index.line_count() as usize, contents.len());
    for (line, content) in contents.iter().enumerate() {
        let l = line as u32;
        assert_eq!(index.line_range(l), Some(*content));
        let chars = if line % 3 == 0 && line < 100_000 {
            3
        } else {
            2
        };
        let expected_end = if line == 100_000 { 0 } else { chars };
        assert_eq!(
            index.position(content.end(), Encoding::Utf32),
            Ok(Position::new(l, expected_end)),
            "line {l}"
        );
    }
}
