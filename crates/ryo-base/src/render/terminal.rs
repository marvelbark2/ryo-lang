//! The terminal renderer, in the layout of Ryo 0.1.

use super::display::{columns, write_shown};
use crate::{Applicability, Diagnostic, Encoding, Severity, SourceDb, SourceFile, Span};
use std::fmt::{self, Write};

const RED: &str = "\x1b[1;31m";
const CYAN: &str = "\x1b[1;36m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const YELLOW: &str = "\x1b[1;33m";
const RESET: &str = "\x1b[0m";

/// How the terminal renderer writes.
///
/// The renderer never looks at the environment: whether to colour (a
/// terminal, `NO_COLOR`, `--color`) is the caller's decision, so output is a
/// pure function of its inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct TerminalOptions {
    /// Whether to emit ANSI colour sequences.
    pub color: bool,
}

impl TerminalOptions {
    /// With colour or without, as the caller decided.
    #[must_use]
    pub const fn new(color: bool) -> TerminalOptions {
        TerminalOptions { color }
    }

    /// Without colour.
    #[must_use]
    pub const fn plain() -> TerminalOptions {
        TerminalOptions { color: false }
    }

    /// With ANSI colour.
    #[must_use]
    pub const fn colored() -> TerminalOptions {
        TerminalOptions { color: true }
    }
}

/// The escape sequences in use: the real ones, or empty strings.
struct Palette {
    red: &'static str,
    cyan: &'static str,
    bold: &'static str,
    dim: &'static str,
    yellow: &'static str,
    reset: &'static str,
}

impl Palette {
    fn new(color: bool) -> Palette {
        let pick = |code: &'static str| if color { code } else { "" };
        Palette {
            red: pick(RED),
            cyan: pick(CYAN),
            bold: pick(BOLD),
            dim: pick(DIM),
            yellow: pick(YELLOW),
            reset: pick(RESET),
        }
    }
}

/// The lines a span covers, resolved against its file.
struct Snippet<'a> {
    span: Span,
    file: Option<&'a SourceFile>,
    /// Offsets clamped to the text and to character boundaries; `start <= end`.
    start: u32,
    end: u32,
    first_line: u32,
    last_line: u32,
}

impl<'a> Snippet<'a> {
    fn new(db: &'a SourceDb, span: Span) -> Snippet<'a> {
        let Some(file) = db.get(span.file) else {
            return Snippet {
                span,
                file: None,
                start: 0,
                end: 0,
                first_line: 0,
                last_line: 0,
            };
        };
        let index = file.line_index();
        let start = index.floor_char_boundary(span.start());
        let end = index.floor_char_boundary(span.end()).max(start);
        let first_line = index.line_of(start);
        let mut last_line = index.line_of(end);
        // A span that ends with a line terminator ends on that line, not at
        // the start of the next.
        if end > start && last_line > first_line && index.line_start(last_line) == Some(end) {
            last_line -= 1;
        }
        Snippet {
            span,
            file: Some(file),
            start,
            end,
            first_line,
            last_line,
        }
    }

    /// The largest line number (from 1) the snippet shows.
    fn max_line_number(&self) -> u32 {
        self.last_line + 1
    }

    fn write_location<W: Write + ?Sized>(&self, out: &mut W) -> fmt::Result {
        match self.file {
            Some(file) => {
                write_shown(out, file.name())?;
                let column = file
                    .position(self.start, Encoding::Utf32)
                    .map_or(0, |p| p.column);
                write!(out, ":{}:{}", self.first_line + 1, column + 1)
            }
            None => write!(out, "<unknown file {}>", self.span.file.index()),
        }
    }
}

/// How a snippet's range is marked.
#[derive(Clone, Copy)]
enum Mark<'a> {
    /// The primary range: carets in the severity's colour, no label.
    Primary(&'static str),
    /// A related range: dashes, then the related message.
    Related(&'a str),
}

/// Writes one diagnostic for a terminal.
///
/// The layout is that of Ryo 0.1, extended for what 0.1 lacked:
///
/// ```text
/// error[SRC0001]: message
///      --> src/main.ryo:3:9
///      |
///    3 | let s = "…"
///      |         ^^^
///      |
///      ::: src/other.ryo:1:5
///      |
///    1 | fn other()
///      |    ----- related message
///      |
///      = hint: a hint
///      = fix: a fix that `ryo fix` applies
///      = suggestion: a fix that is only offered
///
/// ```
///
/// - The header is `error[CODE]: message` (red) or `warning[CODE]: message`
///   (yellow); the message is bold. The gutter and arrows are cyan; hints
///   are dim with a yellow label. These are the 0.1 colours.
/// - The location line gives `file:line:column`, from 1, the column in
///   characters (0.1 gave only the line).
/// - The gutter is as wide as the largest line number shown, and at least 4.
/// - The primary range is marked with carets in the severity's colour, at
///   least one; a range over several lines shows its first and last line
///   (with `...` between when lines are skipped). Related ranges follow,
///   each introduced by `:::`, marked with dashes and labelled with their
///   message.
/// - Hints come first, then fixes, after one empty gutter line.
/// - Every diagnostic ends with an empty line.
///
/// Control characters, tabs and bidirectional formatting characters in
/// source lines, messages and file names are neutralised (see the
/// `display` module); spans past the end of a text or inside a character are
/// clamped; a span whose file is not in `db` is shown without source. The
/// renderer never panics.
///
/// Costs one pass over each line shown and O(log n) to locate each span.
///
/// # Errors
///
/// Only those of `out`.
pub fn render_terminal<W: Write + ?Sized>(
    out: &mut W,
    db: &SourceDb,
    diagnostic: &Diagnostic,
    options: TerminalOptions,
) -> fmt::Result {
    render_as(out, db, diagnostic, diagnostic.severity(), options)
}

/// [`render_terminal`] with the severity given separately, so that tests can
/// render a warning before any warning code is registered.
fn render_as<W: Write + ?Sized>(
    out: &mut W,
    db: &SourceDb,
    diagnostic: &Diagnostic,
    severity: Severity,
    options: TerminalOptions,
) -> fmt::Result {
    let p = Palette::new(options.color);
    let (label, accent) = severity_style(severity, &p);
    write!(
        out,
        "{accent}{label}[{}]{}{}: ",
        diagnostic.code().id(),
        p.reset,
        p.bold
    )?;
    write_shown(out, diagnostic.message())?;
    writeln!(out, "{}", p.reset)?;

    let primary = Snippet::new(db, diagnostic.span());
    let gutter = diagnostic
        .related()
        .iter()
        .map(|r| Snippet::new(db, r.span).max_line_number())
        .fold(primary.max_line_number(), u32::max);
    let gutter = digits(gutter).max(4);

    write!(out, "{:gutter$}{} --> {}", "", p.cyan, p.reset)?;
    primary.write_location(out)?;
    out.write_char('\n')?;
    write_snippet(out, &primary, Mark::Primary(accent), gutter, &p)?;

    for related in diagnostic.related() {
        let snippet = Snippet::new(db, related.span);
        writeln!(out, "{}{:gutter$} |{}", p.cyan, "", p.reset)?;
        write!(out, "{:gutter$}{} ::: {}", "", p.cyan, p.reset)?;
        snippet.write_location(out)?;
        out.write_char('\n')?;
        write_snippet(out, &snippet, Mark::Related(&related.message), gutter, &p)?;
    }

    if !diagnostic.hints().is_empty() || !diagnostic.fixes().is_empty() {
        writeln!(out, "{}{:gutter$} |{}", p.cyan, "", p.reset)?;
        let notes = diagnostic
            .hints()
            .iter()
            .map(|h| ("hint", h.as_str()))
            .chain(diagnostic.fixes().iter().map(|f| {
                let kind = match f.applicability {
                    Applicability::Automatic => "fix",
                    Applicability::Manual => "suggestion",
                };
                (kind, f.title.as_str())
            }));
        for (kind, text) in notes {
            write!(
                out,
                "{:gutter$} {}= {}{kind}{}{}: ",
                "", p.dim, p.yellow, p.reset, p.dim
            )?;
            write_shown(out, text)?;
            writeln!(out, "{}", p.reset)?;
        }
    }
    out.write_char('\n')
}

/// Writes every diagnostic of `diagnostics`, in order.
///
/// # Errors
///
/// Only those of `out`.
pub fn render_terminal_all<W: Write + ?Sized>(
    out: &mut W,
    db: &SourceDb,
    diagnostics: &[Diagnostic],
    options: TerminalOptions,
) -> fmt::Result {
    for diagnostic in diagnostics {
        render_terminal(out, db, diagnostic, options)?;
    }
    Ok(())
}

/// One diagnostic for a terminal, as a string.
#[must_use]
pub fn terminal_string(db: &SourceDb, diagnostic: &Diagnostic, options: TerminalOptions) -> String {
    let mut out = String::new();
    // Writing to a `String` cannot fail.
    let _ = render_terminal(&mut out, db, diagnostic, options);
    out
}

/// The header's label and the colour of the header and the carets: red for
/// an error, yellow for a warning.
fn severity_style(severity: Severity, p: &Palette) -> (&'static str, &'static str) {
    match severity {
        Severity::Error => ("error", p.red),
        Severity::Warning => ("warning", p.yellow),
    }
}

fn digits(n: u32) -> usize {
    n.checked_ilog10().map_or(1, |d| d as usize + 1)
}

fn write_snippet<W: Write + ?Sized>(
    out: &mut W,
    snippet: &Snippet<'_>,
    mark: Mark<'_>,
    gutter: usize,
    p: &Palette,
) -> fmt::Result {
    writeln!(out, "{}{:gutter$} |{}", p.cyan, "", p.reset)?;
    let Some(file) = snippet.file else {
        return Ok(());
    };
    let index = file.line_index();
    let single = snippet.first_line == snippet.last_line;

    let first = index
        .line_range(snippet.first_line)
        .expect("the line of a clamped offset exists");
    let text = &file.text()[first.to_usize()];
    let a = snippet.start.min(first.end()) - first.start();
    let b = if single {
        snippet.end.min(first.end()) - first.start()
    } else {
        first.len()
    };
    write_line(out, snippet.first_line + 1, text, gutter, p)?;
    write_marks(out, text, a as usize, b as usize, mark, single, gutter, p)?;

    if !single {
        if snippet.last_line > snippet.first_line + 1 {
            writeln!(out, "{}{:>gutter$}{}", p.cyan, "...", p.reset)?;
        }
        let last = index
            .line_range(snippet.last_line)
            .expect("the line of a clamped offset exists");
        let text = &file.text()[last.to_usize()];
        let b = snippet.end.min(last.end()) - last.start();
        write_line(out, snippet.last_line + 1, text, gutter, p)?;
        write_marks(out, text, 0, b as usize, mark, true, gutter, p)?;
    }
    Ok(())
}

fn write_line<W: Write + ?Sized>(
    out: &mut W,
    number: u32,
    text: &str,
    gutter: usize,
    p: &Palette,
) -> fmt::Result {
    write!(out, "{}{number:>gutter$} | {}", p.cyan, p.reset)?;
    write_shown(out, text)?;
    out.write_char('\n')
}

#[allow(clippy::too_many_arguments)]
fn write_marks<W: Write + ?Sized>(
    out: &mut W,
    text: &str,
    a: usize,
    b: usize,
    mark: Mark<'_>,
    labelled: bool,
    gutter: usize,
    p: &Palette,
) -> fmt::Result {
    let (from, to) = columns(text, a, b);
    let (color, symbol) = match mark {
        Mark::Primary(accent) => (accent, '^'),
        Mark::Related(_) => (p.cyan, '-'),
    };
    write!(
        out,
        "{}{:gutter$} | {}{color}{:from$}",
        p.cyan, "", p.reset, ""
    )?;
    for _ in 0..(to - from).max(1) {
        out.write_char(symbol)?;
    }
    out.write_str(p.reset)?;
    if let (Mark::Related(message), true) = (mark, labelled) {
        write!(out, " {}", p.cyan)?;
        write_shown(out, message)?;
        out.write_str(p.reset)?;
    }
    out.write_char('\n')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Edit, Fix, TextRange, codes};

    /// `print_diagnostic_full` of Ryo 0.1 (`legacy/crates/ryo-core/src/diagnostic.rs`),
    /// unchanged except that it writes to a `String` instead of standard
    /// error and takes colour as a flag (0.1 always coloured).
    fn legacy_0_1(
        filename: &str,
        source: &str,
        span: (usize, usize),
        message: &str,
        kind: &str,
        hint: Option<&str>,
        color: bool,
    ) -> String {
        let c = |code: &'static str| if color { code } else { "" };
        let (red, cyan, bold, dim, yellow, reset) =
            (c(RED), c(CYAN), c(BOLD), c(DIM), c(YELLOW), c(RESET));
        let mut out = String::new();
        let (line_no, line_start, line_end) = {
            let mut line_no = 1;
            let mut line_start = 0;
            for (i, ch) in source.char_indices() {
                if i >= span.0 {
                    break;
                }
                if ch == '\n' {
                    line_no += 1;
                    line_start = i + 1;
                }
            }
            let mut line_end = source.len();
            for (i, ch) in source[line_start..].char_indices() {
                if ch == '\n' {
                    line_end = line_start + i;
                    break;
                }
            }
            (line_no, line_start, line_end)
        };
        let line = &source[line_start..line_end];
        let gutter_width = format!("{}", line_no).len().max(4);
        writeln!(out, "{red}error[{kind}]{reset}{bold}: {message}{reset}").unwrap();
        writeln!(
            out,
            "{:>gutter_width$}{cyan} --> {reset}{filename}:{line_no}",
            ""
        )
        .unwrap();
        writeln!(out, "{cyan}{:>gutter_width$} |{reset}", "").unwrap();
        writeln!(out, "{cyan}{:>gutter_width$} | {reset}{line}", line_no).unwrap();
        let underline_start = span.0.saturating_sub(line_start);
        let underline_len = (span.1 - span.0).max(1);
        let mut carets = String::new();
        for _ in 0..underline_start {
            carets.push(' ');
        }
        for _ in 0..underline_len {
            carets.push('^');
        }
        writeln!(
            out,
            "{cyan}{:>gutter_width$} | {reset}{red}{carets}{reset}",
            ""
        )
        .unwrap();
        if let Some(hint) = hint {
            writeln!(out, "{cyan}{:>gutter_width$} |{reset}", "").unwrap();
            writeln!(
                out,
                "{:>gutter_width$} {dim}= {yellow}hint{reset}{dim}: {hint}{reset}",
                ""
            )
            .unwrap();
        }
        writeln!(out).unwrap();
        out
    }

    fn db_with(name: &str, text: &str) -> (SourceDb, crate::FileId) {
        let mut db = SourceDb::new();
        let file = db.add(name, text).unwrap();
        (db, file)
    }

    #[test]
    fn matches_the_0_1_layout_byte_for_byte_apart_from_the_column() {
        let mut text = String::new();
        for i in 1..=12_345 {
            text.push_str(&format!("let v{i} = compute(v{}, {i})\n", i / 2));
        }
        let (db, file) = db_with("src/main.ryo", &text);
        let index = db.file(file).line_index();
        for &(line, from, to, hint) in &[
            (0u32, 4u32, 6u32, None),
            (8, 0, 3, Some("a hint")),
            (99, 9, 9, None),
            (12_344, 16, 23, Some("a hint, again")),
        ] {
            let start = index.line_start(line).unwrap();
            let span = Span::new(file, TextRange::new(start + from, start + to));
            let mut d = Diagnostic::new(codes::SRC0001, span, "the message");
            if let Some(h) = hint {
                d = d.with_hint(h);
            }
            for color in [false, true] {
                let options = TerminalOptions { color };
                let ours = terminal_string(&db, &d, options);
                let theirs = legacy_0_1(
                    "src/main.ryo",
                    &text,
                    (span.start() as usize, span.end() as usize),
                    "the message",
                    "SRC0001",
                    hint,
                    color,
                );
                let ours: Vec<&str> = ours.split('\n').collect();
                let theirs: Vec<&str> = theirs.split('\n').collect();
                assert_eq!(ours.len(), theirs.len());
                for (i, (o, t)) in ours.iter().zip(&theirs).enumerate() {
                    if i == 1 {
                        // 0.1 gave `file:line`; we add `:column`.
                        assert_eq!(*o, format!("{t}:{}", from + 1));
                    } else {
                        assert_eq!(o, t, "line {i} of {line}:{from} (colour {color})");
                    }
                }
            }
        }
    }

    #[test]
    fn plain_error_with_hint_written_out() {
        let (db, file) = db_with("src/main.ryo", "route get \"/\" {\n  let x = 1ms + 2\n}\n");
        let d = Diagnostic::new(
            codes::SRC0001,
            Span::new(file, TextRange::new(26, 33)),
            "units differ",
        )
        .with_hint("give both operands a unit");
        let expected = "\
error[SRC0001]: units differ
     --> src/main.ryo:2:11
     |
   2 |   let x = 1ms + 2
     |           ^^^^^^^
     |
     = hint: give both operands a unit

";
        assert_eq!(terminal_string(&db, &d, TerminalOptions::plain()), expected);
    }

    #[test]
    fn coloured_error_written_out() {
        let (db, file) = db_with("a.ryo", "x\n");
        let d = Diagnostic::new(codes::SRC0001, Span::new(file, TextRange::new(0, 1)), "m");
        let expected = "\x1b[1;31merror[SRC0001]\x1b[0m\x1b[1m: m\x1b[0m\n\
                        \x20   \x1b[1;36m --> \x1b[0ma.ryo:1:1\n\
                        \x1b[1;36m     |\x1b[0m\n\
                        \x1b[1;36m   1 | \x1b[0mx\n\
                        \x1b[1;36m     | \x1b[0m\x1b[1;31m^\x1b[0m\n\
                        \n";
        assert_eq!(
            terminal_string(&db, &d, TerminalOptions::colored()),
            expected
        );
    }

    #[test]
    fn related_ranges_fixes_and_wide_gutters_written_out() {
        let mut db = SourceDb::new();
        let mut long = "\n".repeat(99_999);
        long.push_str("fn f(a: int)\n");
        let a = db.add("a.ryo", long).unwrap();
        let b = db.add("b.ryo", "f(\"x\")\n").unwrap();
        let start = db.file(a).line_index().line_start(99_999).unwrap();
        let d = Diagnostic::new(
            codes::SRC0001,
            Span::new(b, TextRange::new(2, 5)),
            "wrong argument",
        )
        .with_related(
            Span::new(a, TextRange::new(start + 5, start + 11)),
            "parameter declared here",
        )
        .with_fix(Fix::automatic(
            "pass an int",
            vec![Edit::replace(Span::new(b, TextRange::new(2, 5)), "1")],
        ))
        .with_fix(Fix::manual("change the parameter", vec![]));
        let expected = "\
error[SRC0001]: wrong argument
       --> b.ryo:1:3
       |
     1 | f(\"x\")
       |   ^^^
       |
       ::: a.ryo:100000:6
       |
100000 | fn f(a: int)
       |      ------ parameter declared here
       |
       = fix: pass an int
       = suggestion: change the parameter

";
        assert_eq!(terminal_string(&db, &d, TerminalOptions::plain()), expected);
    }

    #[test]
    fn multi_line_ranges_show_first_and_last_line() {
        let (db, file) = db_with("a.ryo", "fn f() {\n  one\n  two\n}\nnext\n");
        // From `{` on line 1 to the end of line 4 including its terminator.
        let d = Diagnostic::new(codes::SRC0001, Span::new(file, TextRange::new(7, 23)), "m");
        let expected = "\
error[SRC0001]: m
     --> a.ryo:1:8
     |
   1 | fn f() {
     |        ^
 ...
   4 | }
     | ^

";
        assert_eq!(terminal_string(&db, &d, TerminalOptions::plain()), expected);
        // Two adjacent lines: no `...`.
        let d = Diagnostic::new(codes::SRC0001, Span::new(file, TextRange::new(11, 18)), "m");
        let out = terminal_string(&db, &d, TerminalOptions::plain());
        assert!(
            out.contains("   2 |   one\n     |   ^^^\n   3 |   two\n     | ^^^\n"),
            "{out}"
        );
    }

    #[test]
    fn tabs_controls_and_wide_characters_keep_carets_aligned() {
        let (db, file) = db_with("a.ryo", "\tx = \"漢字\u{1B}[2J\" + y\r\n");
        let text = db.file(file).text();
        let y = text.find('y').unwrap() as u32;
        let esc = text.find('\u{1B}').unwrap() as u32;
        let d = Diagnostic::new(
            codes::SRC0001,
            Span::new(file, TextRange::new(y, y + 1)),
            "m\u{1B}[0m",
        );
        let out = terminal_string(&db, &d, TerminalOptions::plain());
        assert!(!out.contains('\u{1B}'), "{out:?}");
        assert!(!out.contains('\r'), "{out:?}");
        // Tab → 4 columns, `x = "` 5, 漢字 4, ␛ 1, `[2J" + ` 7: `y` is at column 21.
        let expected = format!(
            "error[SRC0001]: m\u{241B}[0m\n     --> a.ryo:1:17\n     |\n   1 |     x = \"漢字\u{241B}[2J\" + y\n     | {}^\n\n",
            " ".repeat(21)
        );
        assert_eq!(out, expected);
        let d = Diagnostic::new(
            codes::SRC0001,
            Span::new(file, TextRange::new(esc, esc + 1)),
            "m",
        );
        let out = terminal_string(&db, &d, TerminalOptions::plain());
        assert!(
            out.ends_with(&format!("     | {}^\n\n", " ".repeat(13))),
            "{out}"
        );
    }

    #[test]
    fn out_of_range_spans_and_unknown_files_do_not_panic() {
        let (db, file) = db_with("a.ryo", "é\nb");
        // Inside `é`, past the end, empty at the end of the text.
        for (s, e) in [(1, 1), (1, 99), (99, 99), (4, 4), (3, 4)] {
            let d = Diagnostic::new(codes::SRC0002, Span::new(file, TextRange::new(s, e)), "m");
            let out = terminal_string(&db, &d, TerminalOptions::plain());
            assert!(out.starts_with("error[SRC0002]: m\n"), "{out}");
            assert!(out.contains('^'), "{out}");
        }
        let empty_end = Diagnostic::new(codes::SRC0002, Span::empty(file, 4), "m");
        assert!(
            terminal_string(&db, &empty_end, TerminalOptions::plain())
                .contains("--> a.ryo:2:2\n     |\n   2 | b\n     |  ^\n")
        );
        let mut other = SourceDb::new();
        other.add("x", "").unwrap();
        let foreign = other.add("y", "").unwrap();
        let d = Diagnostic::new(codes::SRC0002, Span::empty(foreign, 0), "m");
        assert_eq!(
            terminal_string(&db, &d, TerminalOptions::plain()),
            "error[SRC0002]: m\n     --> <unknown file 1>\n     |\n\n"
        );
    }

    #[test]
    fn a_warning_written_out() {
        let (db, file) = db_with("a.ryo", "let unused = 1\n");
        let d = Diagnostic::new(
            codes::SRC0001,
            Span::new(file, TextRange::new(4, 10)),
            "unused",
        )
        .with_related(Span::new(file, TextRange::new(0, 3)), "here");
        let mut plain = String::new();
        render_as(
            &mut plain,
            &db,
            &d,
            Severity::Warning,
            TerminalOptions::plain(),
        )
        .unwrap();
        let expected = "\
warning[SRC0001]: unused
     --> a.ryo:1:5
     |
   1 | let unused = 1
     |     ^^^^^^
     |
     ::: a.ryo:1:1
     |
   1 | let unused = 1
     | --- here

";
        assert_eq!(plain, expected);
        let mut colored = String::new();
        render_as(
            &mut colored,
            &db,
            &d,
            Severity::Warning,
            TerminalOptions::colored(),
        )
        .unwrap();
        assert!(colored.starts_with("\x1b[1;33mwarning[SRC0001]\x1b[0m\x1b[1m: unused\x1b[0m\n"));
        assert!(colored.contains("\x1b[1;36m     | \x1b[0m\x1b[1;33m    ^^^^^^\x1b[0m\n"));
        assert!(
            colored
                .contains("\x1b[1;36m     | \x1b[0m\x1b[1;36m---\x1b[0m \x1b[1;36mhere\x1b[0m\n")
        );
    }

    #[test]
    fn severities_have_their_own_label_and_colour() {
        // No warning code is registered yet, so the choice the renderer
        // makes for a warning is checked on its own.
        let p = Palette::new(true);
        assert_eq!(severity_style(Severity::Warning, &p), ("warning", YELLOW));
        assert_eq!(severity_style(Severity::Error, &p), ("error", RED));
        assert_eq!(
            severity_style(Severity::Warning, &Palette::new(false)),
            ("warning", "")
        );
    }

    #[test]
    fn digits_of_line_numbers() {
        assert_eq!(digits(1), 1);
        assert_eq!(digits(9), 1);
        assert_eq!(digits(10), 2);
        assert_eq!(digits(100_000), 6);
    }
}
