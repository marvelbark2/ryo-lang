/// Source-level formatter for Ryo.
///
/// Works on raw source text (not AST), so it handles files with
/// syntax errors and is fast.

pub fn format_source(input: &str) -> String {
    let lines: Vec<&str> = input.lines().collect();
    let mut out = Vec::with_capacity(lines.len());
    let mut indent: i32 = 0;
    let unit = "  ";

    for raw in &lines {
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
        let display = (indent - leading_closes).max(0) as usize;

        // Normalize the line
        let normalized = normalize_line(line);

        // Pipeline extra indent (+1 for |> lines)
        let extra: usize = if normalized.starts_with("|>") { 1 } else { 0 };

        let total = display + extra;
        let mut formatted = String::with_capacity(total * unit.len() + normalized.len());
        for _ in 0..total {
            formatted.push_str(unit);
        }
        formatted.push_str(&normalized);
        out.push(formatted.trim_end().to_string());

        // Update indent for the NEXT line using full net brace delta
        let delta = count_net_braces(line);
        indent = (indent + delta).max(0);
    }

    // Remove trailing blank lines, add final newline
    while out.last().map_or(false, |l| l.is_empty()) {
        out.pop();
    }
    out.push(String::new());

    out.join("\n")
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
        if rest.starts_with("else") {
            let after_else = rest[4..].trim_start();
            if after_else.starts_with('{') {
                let after_brace = after_else[1..].trim_start();
                if after_brace.is_empty() {
                    s = format!("{}}} else {{", &s[..pos]);
                } else {
                    s = format!("{}}} else {{ {after_brace}", &s[..pos]);
                }
            }
        }
        // "} catch" normalization
        let rest2 = s[pos + 1..].trim_start();
        if rest2.starts_with("catch") {
            let after_catch = rest2[5..].trim_start();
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

/// Count net brace depth change (open - close), while skipping
/// string literals and comments.
fn count_net_braces(line: &str) -> i32 {
    let mut net = 0i32;
    let chars: Vec<char> = line.chars().collect();
    let len = chars.len();
    let mut i = 0;
    let mut in_str = false;
    let mut quote = ' ';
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

    net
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
}
