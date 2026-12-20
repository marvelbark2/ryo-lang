//! The three outputs of `spec-rules`: the registry (`spec/rules.json`), the
//! text sidecar (`--text`) and the grammar (`--grammar`).
//!
//! Each output is a pure function of the specification's bytes: no path, time
//! or environment enters it, and every collection is written in the order the
//! reader produced (by section, then by line), so two runs give the same bytes.

use std::fmt::Write as _;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::parse::{GrammarBlock, Rule};

/// The registry format this tool writes.
pub const FORMAT: u32 = 1;

/// Length of a sidecar excerpt, in Unicode scalar values.
pub const EXCERPT_CHARS: usize = 160;

/// Lower-case hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// `spec/rules.json`. Field order is serialisation order (level-3 brief).
#[derive(Debug, Serialize)]
struct Registry<'a> {
    format: u32,
    spec_sha256: &'a str,
    rules: Vec<RegistryRule<'a>>,
}

#[derive(Debug, Serialize)]
struct RegistryRule<'a> {
    id: &'a str,
    section: &'a str,
    kind: &'a str,
    text_sha256: String,
}

/// The untracked sidecar: the registry plus the words.
#[derive(Debug, Serialize)]
struct Sidecar<'a> {
    format: u32,
    spec_sha256: &'a str,
    rules: Vec<SidecarRule<'a>>,
}

#[derive(Debug, Serialize)]
struct SidecarRule<'a> {
    id: &'a str,
    section: &'a str,
    kind: &'a str,
    text_sha256: String,
    heading: &'a str,
    excerpt: String,
}

/// Pretty JSON with two-space indentation and a trailing newline.
fn pretty<T: Serialize>(value: &T) -> String {
    let mut json = serde_json::to_string_pretty(value)
        .unwrap_or_else(|e| unreachable!("plain structs of strings always encode: {e}"));
    json.push('\n');
    json
}

/// The bytes of `spec/rules.json`: ids, sections, kinds and text hashes only
/// (owner decision OD-1: no specification text in a tracked file).
pub fn registry(spec_sha256: &str, rules: &[Rule]) -> String {
    pretty(&Registry {
        format: FORMAT,
        spec_sha256,
        rules: rules
            .iter()
            .map(|r| RegistryRule {
                id: &r.id,
                section: &r.section,
                kind: r.kind.as_str(),
                text_sha256: sha256_hex(r.text.as_bytes()),
            })
            .collect(),
    })
}

/// The bytes of the `--text` sidecar: the registry's rules, in its order,
/// each with its section's `heading` and an `excerpt` of its text (the first
/// [`EXCERPT_CHARS`] characters, nothing appended).
pub fn sidecar(spec_sha256: &str, rules: &[Rule]) -> String {
    pretty(&Sidecar {
        format: FORMAT,
        spec_sha256,
        rules: rules
            .iter()
            .map(|r| SidecarRule {
                id: &r.id,
                section: &r.section,
                kind: r.kind.as_str(),
                text_sha256: sha256_hex(r.text.as_bytes()),
                heading: &r.heading,
                excerpt: r.text.chars().take(EXCERPT_CHARS).collect(),
            })
            .collect(),
    })
}

/// Text that is safe inside an EBNF comment `(* … *)`.
fn comment_safe(text: &str) -> String {
    text.replace("*)", "* )").replace("(*", "( *")
}

/// The bytes of the `--grammar` file: a header of EBNF comments naming the
/// specification's hash, then every `ebnf` block of §2 and §3 verbatim, in
/// document order, each after a comment naming its section.
pub fn grammar(spec_sha256: &str, blocks: &[GrammarBlock]) -> String {
    let mut out = String::new();
    out.push_str(
        "(* The grammar of the Ryo language: every `ebnf` block of sections 2 and 3 *)\n\
         (* of the specification, verbatim and in document order. Do not edit: *)\n\
         (* regenerate with `cargo run -p xtask --bin spec-rules -- <spec> --grammar <out>`. *)\n",
    );
    let _ = writeln!(out, "(* Specification SHA-256: {spec_sha256} *)");
    for block in blocks {
        let _ = writeln!(out, "\n(* §{} *)", comment_safe(&block.heading));
        for line in &block.lines {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::Kind;

    fn rule(text: &str) -> Rule {
        Rule {
            id: "R-1.1-1".into(),
            section: "1.1".into(),
            section_key: vec![1, 1],
            kind: Kind::Item,
            text: text.into(),
            heading: "1.1 Purpose".into(),
            line: 1,
        }
    }

    #[test]
    fn sha256_of_the_empty_string() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn registry_has_the_brief_key_order_and_a_trailing_newline() {
        let out = registry("ab", &[rule("1. x")]);
        assert_eq!(
            out,
            format!(
                "{{\n  \"format\": 1,\n  \"spec_sha256\": \"ab\",\n  \"rules\": [\n    {{\n      \
                 \"id\": \"R-1.1-1\",\n      \"section\": \"1.1\",\n      \"kind\": \"item\",\n      \
                 \"text_sha256\": \"{}\"\n    }}\n  ]\n}}\n",
                sha256_hex(b"1. x")
            )
        );
    }

    #[test]
    fn excerpts_are_cut_by_characters_not_bytes() {
        let text: String = "é".repeat(200);
        let out = sidecar("ab", &[rule(&text)]);
        let value: serde_json::Value = serde_json::from_str(&out).expect("json");
        let excerpt = value["rules"][0]["excerpt"].as_str().expect("excerpt");
        assert_eq!(excerpt.chars().count(), EXCERPT_CHARS);
    }

    #[test]
    fn grammar_comments_cannot_be_closed_by_a_heading() {
        let out = grammar(
            "ab",
            &[GrammarBlock {
                heading: "2.4 Odd *) name".into(),
                lines: vec!["a = b ;".into()],
            }],
        );
        assert!(out.contains("(* §2.4 Odd * ) name *)\na = b ;\n"));
        assert!(out.contains("Specification SHA-256: ab"));
    }
}
