use crate::core::span::Span;

/// Print a diagnostic with source context.
///
/// Example:
///
///  --> app.ryo
///  12 | return foo + 1
///     |        ^^^
///  error: Use of undefined variable 'foo'
///
pub fn print_diagnostic(filename: &str, source: &str, span: Span, message: &str, kind: &str) {
    let (line_no, line_start, line_end) = locate_line(source, span.start);

    let line = &source[line_start..line_end];

    println!(" --> {}", filename);
    println!("{:>4} | {}", line_no, line);

    // caret underline
    let mut caret_line = String::new();
    caret_line.push_str("     | ");

    let underline_start = span.start.saturating_sub(line_start);
    let underline_len = (span.end - span.start).max(1);

    for _ in 0..underline_start {
        caret_line.push(' ');
    }

    for _ in 0..underline_len {
        caret_line.push('^');
    }

    println!("{}", caret_line);
    println!(" {}: {}", kind, message);
}

/// Returns (line_number, line_start_index, line_end_index)
fn locate_line(source: &str, index: usize) -> (usize, usize, usize) {
    let mut line_no = 1;
    let mut line_start = 0;

    for (i, ch) in source.char_indices() {
        if i >= index {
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
}
