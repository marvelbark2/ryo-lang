//! The `unsafe` audit of plan ch. 4.5 and gate 3 of ch. 6.4.
//!
//! `unsafe` code is confined to the crates in [`ALLOWED`]. Every other
//! workspace crate must contain no `unsafe` token outside comments and
//! literals, and must declare `#![forbid(unsafe_code)]` in each of its crate
//! roots, so that the compiler enforces the rule between audits.

use std::path::{Path, PathBuf};

use crate::workspace_packages;

/// Crates permitted to contain `unsafe` (plan ch. 4.5).
pub(crate) const ALLOWED: &[&str] = &["ryo-rt", "ryo-vm", "ryo-jit", "ryo-http"];

pub(crate) fn run(root: &Path) -> Result<(), String> {
    let pkgs = workspace_packages(root)?;
    let mut problems = Vec::new();
    let mut files_scanned = 0usize;
    for p in pkgs.values() {
        if ALLOWED.contains(&p.name.as_str()) {
            continue;
        }
        let mut files = Vec::new();
        collect_rs(&p.manifest_dir, &mut files);
        for f in &files {
            files_scanned += 1;
            let Ok(text) = std::fs::read_to_string(f) else {
                problems.push(format!("{}: cannot read", f.display()));
                continue;
            };
            for line in unsafe_lines(&text) {
                problems.push(format!(
                    "{}:{}: `unsafe` in crate `{}`, which plan ch. 4.5 does not allow",
                    rel(root, f),
                    line,
                    p.name
                ));
            }
        }
        for root_file in &p.lib_and_bin_roots {
            let text = std::fs::read_to_string(root_file).unwrap_or_default();
            if !declares_forbid(&text) {
                problems.push(format!(
                    "{}: crate root of `{}` must declare `#![forbid(unsafe_code)]`",
                    rel(root, root_file),
                    p.name
                ));
            }
        }
    }
    if problems.is_empty() {
        println!("unsafe-audit: ok ({files_scanned} files outside {ALLOWED:?})");
        Ok(())
    } else {
        for x in &problems {
            eprintln!("unsafe-audit: {x}");
        }
        Err(format!("{} unsafe-audit finding(s)", problems.len()))
    }
}

fn rel(root: &Path, f: &Path) -> String {
    f.strip_prefix(root).unwrap_or(f).display().to_string()
}

fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if path.is_dir() {
            if name == "target" || name.starts_with('.') {
                continue;
            }
            collect_rs(&path, out);
        } else if name.ends_with(".rs") {
            out.push(path);
        }
    }
}

fn declares_forbid(text: &str) -> bool {
    strip_comments_and_literals(text)
        .split_whitespace()
        .collect::<String>()
        .contains("#![forbid(unsafe_code)]")
}

/// Line numbers (1-based) of `unsafe` tokens outside comments and literals.
pub(crate) fn unsafe_lines(text: &str) -> Vec<usize> {
    let code = strip_comments_and_literals(text);
    let bytes = code.as_bytes();
    let mut lines = Vec::new();
    let mut line = 1usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if is_ident_start(b) {
            let start = i;
            while i < bytes.len() && is_ident_continue(bytes[i]) {
                i += 1;
            }
            let prev_raw = start >= 2 && &bytes[start - 2..start] == b"r#";
            if &bytes[start..i] == b"unsafe" && !prev_raw {
                lines.push(line);
            }
            continue;
        }
        i += 1;
    }
    lines.dedup();
    lines
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Replaces the contents of comments, string, byte-string, raw-string and char
/// literals with spaces, keeping line terminators so line numbers survive.
pub(crate) fn strip_comments_and_literals(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0usize;
    let blank = |c: u8| if c == b'\n' { b'\n' } else { b' ' };
    while i < b.len() {
        // line comment
        if b[i] == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                out.push(b' ');
                i += 1;
            }
            continue;
        }
        // block comment (nested)
        if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
            let mut depth = 0usize;
            while i < b.len() {
                if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    out.extend_from_slice(b"  ");
                    i += 2;
                } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    out.extend_from_slice(b"  ");
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    out.push(blank(b[i]));
                    i += 1;
                }
            }
            continue;
        }
        // raw strings: r"..", r#".."#, br#".."#
        let raw_start =
            if b[i] == b'r' && (b.get(i + 1) == Some(&b'"') || b.get(i + 1) == Some(&b'#')) {
                Some(i + 1)
            } else if b[i] == b'b'
                && b.get(i + 1) == Some(&b'r')
                && (b.get(i + 2) == Some(&b'"') || b.get(i + 2) == Some(&b'#'))
            {
                Some(i + 2)
            } else {
                None
            };
        let prev_is_ident = i > 0 && is_ident_continue(b[i - 1]);
        if let (Some(mut j), false) = (raw_start, prev_is_ident) {
            let mut hashes = 0usize;
            while b.get(j) == Some(&b'#') {
                hashes += 1;
                j += 1;
            }
            if b.get(j) == Some(&b'"') {
                out.extend(std::iter::repeat_n(b' ', j + 1 - i));
                i = j + 1;
                loop {
                    if i >= b.len() {
                        break;
                    }
                    if b[i] == b'"'
                        && b[i + 1..]
                            .iter()
                            .take(hashes)
                            .filter(|&&c| c == b'#')
                            .count()
                            == hashes
                        && b.len() >= i + 1 + hashes
                    {
                        out.extend(std::iter::repeat_n(b' ', hashes + 1));
                        i += 1 + hashes;
                        break;
                    }
                    out.push(blank(b[i]));
                    i += 1;
                }
                continue;
            }
        }
        // ordinary and byte strings
        if b[i] == b'"' {
            out.push(b' ');
            i += 1;
            while i < b.len() {
                if b[i] == b'\\' {
                    out.push(b' ');
                    if i + 1 < b.len() {
                        out.push(blank(b[i + 1]));
                    }
                    i += 2;
                    continue;
                }
                if b[i] == b'"' {
                    out.push(b' ');
                    i += 1;
                    break;
                }
                out.push(blank(b[i]));
                i += 1;
            }
            continue;
        }
        // char literal vs lifetime: 'x' or '\n' or '\u{..}'
        if b[i] == b'\'' {
            let is_char = if b.get(i + 1) == Some(&b'\\') {
                true
            } else {
                // 'c' where the char may be multi-byte UTF-8
                let mut j = i + 1;
                if j < b.len() {
                    j += utf8_len(b[j]);
                }
                b.get(j) == Some(&b'\'')
            };
            if is_char {
                out.push(b' ');
                i += 1;
                while i < b.len() {
                    if b[i] == b'\\' {
                        out.extend_from_slice(b"  ");
                        i += 2;
                        continue;
                    }
                    if b[i] == b'\'' {
                        out.push(b' ');
                        i += 1;
                        break;
                    }
                    out.push(blank(b[i]));
                    i += 1;
                }
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn utf8_len(first: u8) -> usize {
    match first {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_planted_unsafe_block() {
        let src =
            "fn f() {\n    let x = 1;\n    unsafe { core::hint::unreachable_unchecked() }\n}\n";
        assert_eq!(unsafe_lines(src), vec![3]);
    }

    #[test]
    fn finds_unsafe_fn_impl_and_trait() {
        assert_eq!(
            unsafe_lines("unsafe fn a() {}\nunsafe impl Send for X {}\n"),
            vec![1, 2]
        );
    }

    #[test]
    fn ignores_comments_strings_and_raw_identifiers() {
        let src = r####"
// unsafe in a comment
/* unsafe /* nested unsafe */ still comment */
let s = "unsafe";
let r = r#"unsafe "quoted" "#;
let c = 'u';
let r#unsafe = 3;
fn life<'a>(x: &'a str) -> &'a str { x }
let unsafe_count = 0;
"####;
        assert!(unsafe_lines(src).is_empty(), "{:?}", unsafe_lines(src));
    }

    #[test]
    fn forbid_attribute_is_recognised() {
        assert!(declares_forbid("//! doc\n#![forbid(unsafe_code)]\n"));
        assert!(declares_forbid("#![forbid( unsafe_code )]"));
        assert!(!declares_forbid("// #![forbid(unsafe_code)]\n"));
        assert!(!declares_forbid("#![deny(unsafe_code)]"));
    }
}
