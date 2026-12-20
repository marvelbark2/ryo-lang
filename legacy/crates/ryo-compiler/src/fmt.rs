/// Source-level formatter for Ryo.
///
/// Works on raw source text (not AST), so it handles files with
/// syntax errors and is fast.
pub fn format_source(input: &str) -> String {
    let lines: Vec<&str> = input.lines().collect();
    let mut out = Vec::with_capacity(lines.len());
    let mut indent: i32 = 0;
    let unit = "  ";

    // HTML block state so nested tags inside `html { ... }` get proper
    // indentation (the generic brace formatter alone cannot infer tag nesting).
    let mut in_html = false;
    let mut html_depth: i32 = 0;
    let mut html_base_indent: i32 = 0;

    // String state carried across lines so that multi-line string literals
    // (e.g. `database.query("\n  SELECT ...\n", [])`) don't desynchronise
    // brace counting and explode subsequent indentation.
    let mut in_str = false;
    let mut quote = ' ';

    for raw in &lines {
        // Inside a multi-line string: pass the line through verbatim, only
        // updating string state. Don't touch indentation or normalize.
        // Brace deltas in the *tail* of the line (after the closing quote)
        // still affect subsequent indentation.
        if in_str {
            out.push(raw.to_string());
            let (delta, ni, nq) = scan_line(raw, in_str, quote);
            indent = (indent + delta).max(0);
            in_str = ni;
            quote = nq;
            continue;
        }

        let line = raw.trim();

        // Blank lines
        if line.is_empty() {
            out.push(String::new());
            continue;
        }

        // How many close-braces at the very start of the trimmed line?
        let leading_closes = count_leading_closes(line);

        // Compute display indent: dedent for leading closes but don't
        // mutate `indent` yet — net_braces will handle the full delta.
        let display_i32 = (indent - leading_closes).max(0);

        // Normalize the line
        let normalized = normalize_line(line);

        // HTML-aware indentation: in html blocks, apply tag depth to all
        // emitted lines. Closing tags align with their corresponding open tags.
        let html_extra: i32 = if in_html {
            let trimmed = normalized.trim_start();
            if trimmed.starts_with("</") {
                (html_depth - 1).max(0)
            } else {
                html_depth.max(0)
            }
        } else {
            0
        };

        let display = (display_i32 + html_extra).max(0) as usize;

        // Pipeline extra indent (+1 for |> lines)
        let extra: usize = if normalized.starts_with("|>") { 1 } else { 0 };

        let total = display + extra;
        let mut formatted = String::with_capacity(total * unit.len() + normalized.len());
        for _ in 0..total {
            formatted.push_str(unit);
        }
        formatted.push_str(&normalized);
        out.push(formatted.trim_end().to_string());

        // Enter html-mode after formatting the opening `html {` line.
        if !in_html && contains_html_open(line) {
            in_html = true;
            html_depth = 0;
            html_base_indent = display_i32;
        }

        // Track tag nesting while in html-mode.
        if in_html {
            html_depth = (html_depth + html_tag_delta(&normalized)).max(0);
        }

        // Update indent + string state for the NEXT line using full scan.
        let (delta, ni, nq) = scan_line(line, false, ' ');
        indent = (indent + delta).max(0);
        in_str = ni;
        quote = nq;

        // Exit html-mode when we close the `html { ... }` expression block.
        // At this point all tags should already be closed (html_depth == 0).
        if in_html {
            let closes_html_block = normalized == "}" && display_i32 <= html_base_indent;
            if closes_html_block {
                in_html = false;
                html_depth = 0;
            }
        }
    }

    // Remove trailing blank lines, add final newline
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out.push(String::new());

    out.join("\n")
}

/// Detect `html {` expression open on a source line.
fn contains_html_open(line: &str) -> bool {
    // Keep it lightweight: formatter is source-based and tolerant of broken code.
    line.contains("html {")
}

/// Net HTML tag depth change for one line.
///
/// +1 for opening tags, -1 for closing tags, 0 for self-closing/void tags.
fn html_tag_delta(line: &str) -> i32 {
    const VOID_TAGS: [&str; 14] = [
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param",
        "source", "track", "wbr",
    ];

    let mut delta = 0i32;
    let bytes = line.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }

        // HTML comment: <!-- ... -->
        if i + 3 < bytes.len() && &bytes[i..i + 4] == b"<!--" {
            if let Some(end) = line[i + 4..].find("-->") {
                i += 4 + end + 3;
            } else {
                break;
            }
            continue;
        }

        let Some(close_rel) = line[i + 1..].find('>') else {
            break;
        };
        let end = i + 1 + close_rel;
        let inside = line[i + 1..end].trim();

        if inside.is_empty() {
            i = end + 1;
            continue;
        }

        // <!doctype ...>, <?xml ...?>, etc.
        if inside.starts_with('!') || inside.starts_with('?') {
            i = end + 1;
            continue;
        }

        if inside.starts_with('/') {
            delta -= 1;
            i = end + 1;
            continue;
        }

        let self_closing = inside.ends_with('/');
        let tag_name = inside
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_end_matches('/')
            .trim_start_matches('@')
            .to_ascii_lowercase();
        let is_void = VOID_TAGS.contains(&tag_name.as_str());

        if !self_closing && !is_void {
            delta += 1;
        }

        i = end + 1;
    }

    delta
}

/// Count leading close-brace characters at the start of the (trimmed) line.
fn count_leading_closes(line: &str) -> i32 {
    let mut count = 0i32;
    for ch in line.chars() {
        match ch {
            '}' | ']' | ')' => count += 1,
            ' ' | '\t' => {}
            _ => break,
        }
    }
    count
}

/// Normalize spacing around braces, else, catch keywords.
fn normalize_line(line: &str) -> String {
    let mut s = line.to_string();

    // "} else {" normalization
    if let Some(pos) = s.find('}') {
        let rest = s[pos + 1..].trim_start();
        if let Some(after_else) = rest.strip_prefix("else") {
            let after_else = after_else.trim_start();
            if let Some(after_brace) = after_else.strip_prefix('{') {
                let after_brace = after_brace.trim_start();
                if after_brace.is_empty() {
                    s = format!("{}}} else {{", &s[..pos]);
                } else {
                    s = format!("{}}} else {{ {after_brace}", &s[..pos]);
                }
            }
        }
        // "} catch" normalization
        let rest2 = s[pos + 1..].trim_start();
        if let Some(after_catch) = rest2.strip_prefix("catch") {
            let after_catch = after_catch.trim_start();
            if after_catch.starts_with('(') {
                s = format!("{}}} catch{}", &s[..pos], after_catch);
            } else if after_catch.starts_with("=>") {
                s = format!("{}}} catch {}", &s[..pos], after_catch);
            }
        }
    }

    // Trailing " {" normalization
    let trimmed_end = s.trim_end();
    if trimmed_end.ends_with('{') && trimmed_end.len() > 1 {
        let before_brace = trimmed_end[..trimmed_end.len() - 1].trim_end();
        if !before_brace.is_empty() && !before_brace.ends_with('{') {
            s = format!("{before_brace} {{");
        }
    }

    s
}

/// Count net brace depth change (open - close) for a line, while skipping
/// string literals and comments. Returns the new in-string state so that
/// multi-line string literals (e.g. embedded SQL) are tracked across lines.
///
/// `in_str` / `quote` describe whether we entered this line already inside
/// a string literal opened on a previous line.
fn scan_line(line: &str, in_str: bool, quote: char) -> (i32, bool, char) {
    let mut net = 0i32;
    let chars: Vec<char> = line.chars().collect();
    let len = chars.len();
    let mut i = 0;
    let mut in_str = in_str;
    let mut quote = quote;
    let mut esc = false;

    while i < len {
        let ch = chars[i];
        let next = if i + 1 < len { chars[i + 1] } else { '\0' };

        // Line comment
        if !in_str && ch == '/' && next == '/' {
            break;
        }

        if in_str {
            if esc {
                esc = false;
                i += 1;
                continue;
            }
            if ch == '\\' {
                esc = true;
                i += 1;
                continue;
            }
            if ch == quote {
                in_str = false;
            }
            i += 1;
            continue;
        }

        if ch == '"' || ch == '\'' {
            in_str = true;
            quote = ch;
            i += 1;
            continue;
        }

        match ch {
            '{' | '[' | '(' => net += 1,
            '}' | ']' | ')' => net -= 1,
            _ => {}
        }

        i += 1;
    }

    (net, in_str, quote)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_basic_indent() {
        let input = "server {\nget \"/\" {\nreturn text(\"hi\")\n}\n}";
        let expected = "server {\n  get \"/\" {\n    return text(\"hi\")\n  }\n}\n";
        assert_eq!(format_source(input), expected);
    }

    #[test]
    fn test_blank_passthrough() {
        let input = "let x = 1\n\nlet y = 2";
        let expected = "let x = 1\n\nlet y = 2\n";
        assert_eq!(format_source(input), expected);
    }

    #[test]
    fn test_pipeline_extra_indent() {
        let input = "[1,2,3]\n|> map(x => x * 2)\n|> collect()";
        let expected = "[1,2,3]\n  |> map(x => x * 2)\n  |> collect()\n";
        assert_eq!(format_source(input), expected);
    }

    #[test]
    fn test_nested_blocks() {
        let input = "server {\nget \"/\" {\nlet x = 1\n}\nget \"/b\" {\nlet y = 2\n}\n}";
        let expected =
            "server {\n  get \"/\" {\n    let x = 1\n  }\n  get \"/b\" {\n    let y = 2\n  }\n}\n";
        assert_eq!(format_source(input), expected);
    }

    #[test]
    fn test_else_block() {
        let input = "if x {\nprint(1)\n}  else  {\nprint(2)\n}";
        let expected = "if x {\n  print(1)\n} else {\n  print(2)\n}\n";
        assert_eq!(format_source(input), expected);
    }

    #[test]
    fn test_multiline_string_does_not_break_indent() {
        // The multi-line SQL string must not desynchronise brace counting.
        // Previously, the opening `(` was counted but the closing `)` lived
        // on a line whose leading `"` re-opened the string scanner, so the
        // close was lost and every following declaration drifted +1 indent.
        let input = "\
server {
get \"/\" {
let rows = database.query(\"
    SELECT id FROM users WHERE id = ?
\", [1])
return json({ ok: true })
}
}
server \"api\" {
get \"/v1\" {
return text(\"ok\")
}
}";
        let out = format_source(input);
        let expected = "\
server {
  get \"/\" {
    let rows = database.query(\"
    SELECT id FROM users WHERE id = ?
\", [1])
    return json({ ok: true })
  }
}
server \"api\" {
  get \"/v1\" {
    return text(\"ok\")
  }
}
";
        assert_eq!(out, expected);
    }

    #[test]
    fn test_html_block_nested_tags_indent() {
        let input = "fn page() {\nreturn html {\n<html>\n<body>\n<div>\n<p>hello</p>\n</div>\n{\nif true {\n<span>ok</span>\n}\n}\n</body>\n</html>\n}\n}";
        let expected = "fn page() {\n  return html {\n    <html>\n      <body>\n        <div>\n          <p>hello</p>\n        </div>\n        {\n          if true {\n            <span>ok</span>\n          }\n        }\n      </body>\n    </html>\n  }\n}\n";
        assert_eq!(format_source(input), expected);
    }

    #[test]
    fn test_html_void_and_self_closing_tags_do_not_increase_depth() {
        let input = "fn page() {\nreturn html {\n<div>\n<img src=\"/a.png\" />\n<input type=\"text\" />\n<br>\n</div>\n}\n}";
        let expected = "fn page() {\n  return html {\n    <div>\n      <img src=\"/a.png\" />\n      <input type=\"text\" />\n      <br>\n    </div>\n  }\n}\n";
        assert_eq!(format_source(input), expected);
    }
}
