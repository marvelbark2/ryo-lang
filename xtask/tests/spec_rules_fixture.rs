//! Audits of the hand-derived goldens of the `spec-rules` tests (T-G-03).
//!
//! These tests do not run `spec-rules`. They check that the expected files in
//! `tests/fixtures/spec-rules/` are consistent with the fixture and with the
//! brief, so that a transcription slip in a golden cannot pass for a bug in
//! the implementation (or hide one). See `spec_rules.rs` for the derivation
//! rules the goldens follow.

mod common;

use common::{
    EXCERPT_CHARS, Registry, Sidecar, check_registry, fixture, fixture_text, parse_registry,
    parse_sidecar_golden, sha256_hex,
};

/// Rules whose normalised text is longer than [`EXCERPT_CHARS`], with that
/// text in full (derived by hand from the fixture). Their excerpts are cut,
/// so the excerpt alone cannot be hashed to check `text_sha256`.
const LONG_RULES: &[(&str, &str)] = &[(
    "R-2.7-1",
    r#"1. `\u{H}` stands for the character with hexadecimal code `H` — one to six digits; codes D800 … DFFF are refused (§2.5), so `"\u{D800}"` is an error, and likewise every code above 10FFFF, wherever it is written."#,
)];

fn registry_golden() -> Registry {
    let bytes = std::fs::read(fixture("expected-rules.json")).expect("read expected-rules.json");
    parse_registry(&bytes, "expected-rules.json")
}

/// `spec_sha256` of both goldens is the SHA-256 of the fixture's bytes.
/// Editing `mini-spec.md` without updating the goldens fails here first.
#[test]
fn goldens_name_the_fixture_hash() {
    let bytes = std::fs::read(fixture("mini-spec.md")).expect("read mini-spec.md");
    let actual = sha256_hex(&bytes);
    assert_eq!(
        registry_golden().spec_sha256,
        actual,
        "expected-rules.json: spec_sha256 is not the hash of mini-spec.md"
    );
    assert_eq!(
        parse_sidecar_golden().spec_sha256,
        actual,
        "expected-rules-text.json: spec_sha256 is not the hash of mini-spec.md"
    );
}

/// The registry golden is pretty-printed JSON with two-space indentation, the
/// brief's key order and a trailing newline (level-3 decisions): re-encoding
/// it through the format-1 types reproduces it byte for byte.
#[test]
fn registry_golden_is_canonical_format_1() {
    let text = fixture_text("expected-rules.json");
    let parsed: Registry = parse_registry(text.as_bytes(), "expected-rules.json");
    let reencoded = serde_json::to_string_pretty(&parsed).expect("encode") + "\n";
    assert_eq!(text, reencoded, "expected-rules.json is not canonical");

    let text = fixture_text("expected-rules-text.json");
    let parsed: Sidecar = serde_json::from_str(&text).expect("parse expected-rules-text.json");
    let reencoded = serde_json::to_string_pretty(&parsed).expect("encode") + "\n";
    assert_eq!(text, reencoded, "expected-rules-text.json is not canonical");
}

/// The sidecar golden has the registry golden's rules, in the same order, with
/// the same sections, kinds and hashes.
#[test]
fn registry_and_sidecar_goldens_agree() {
    let registry = registry_golden();
    let sidecar = parse_sidecar_golden();
    assert_eq!(registry.format, sidecar.format);
    assert_eq!(registry.rules.len(), sidecar.rules.len());
    for (r, s) in registry.rules.iter().zip(&sidecar.rules) {
        assert_eq!(
            (&r.id, &r.section, &r.kind, &r.text_sha256),
            (&s.id, &s.section, &s.kind, &s.text_sha256),
            "registry and sidecar goldens disagree"
        );
    }
}

/// Each `text_sha256` of the goldens is the SHA-256 of the rule's normalised
/// text: for a rule of at most 160 characters the excerpt is that whole text;
/// for a longer one the full text is in [`LONG_RULES`], and its excerpt is its
/// first 160 Unicode scalar values (not bytes), with nothing appended.
#[test]
fn golden_hashes_are_the_hashes_of_the_excerpts() {
    let sidecar = parse_sidecar_golden();
    let mut cut = 0;
    for rule in &sidecar.rules {
        let chars = rule.excerpt.chars().count();
        assert!(
            chars <= EXCERPT_CHARS,
            "{}: excerpt has {chars} characters",
            rule.id
        );
        assert_eq!(
            rule.excerpt,
            rule.excerpt
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            "{}: excerpt is not whitespace-normalised",
            rule.id
        );
        if chars < EXCERPT_CHARS {
            assert_eq!(
                sha256_hex(rule.excerpt.as_bytes()),
                rule.text_sha256,
                "{}: text_sha256 is not the hash of its (whole) excerpt",
                rule.id
            );
            continue;
        }
        let full = LONG_RULES
            .iter()
            .find(|(id, _)| *id == rule.id)
            .map(|(_, text)| *text)
            .unwrap_or_else(|| {
                panic!(
                    "{}: excerpt is cut but the rule is not in LONG_RULES",
                    rule.id
                )
            });
        assert_eq!(
            sha256_hex(full.as_bytes()),
            rule.text_sha256,
            "{}: text_sha256 is not the hash of its full text",
            rule.id
        );
        let by_chars: String = full.chars().take(EXCERPT_CHARS).collect();
        assert_eq!(
            rule.excerpt, by_chars,
            "{}: excerpt is not the first 160 characters",
            rule.id
        );
        cut += 1;
    }
    assert_eq!(
        cut,
        LONG_RULES.len(),
        "every rule of LONG_RULES is in the sidecar golden"
    );

    // The fixture's long rule must make a byte-based or trimming cut visible:
    // multi-byte characters before the cut, and letters on both sides of it.
    let (_, full) = LONG_RULES[0];
    let chars: Vec<char> = full.chars().collect();
    assert!(chars.len() > EXCERPT_CHARS);
    assert!(chars[EXCERPT_CHARS - 1].is_alphabetic() && chars[EXCERPT_CHARS].is_alphabetic());
    let by_chars: String = chars[..EXCERPT_CHARS].iter().collect();
    assert_ne!(
        by_chars.len(),
        EXCERPT_CHARS,
        "the cut must differ from a 160-byte cut"
    );
}

/// The goldens satisfy the identifier scheme, uniqueness and numeric order,
/// and the fixture exercises every identifier kind of the brief.
#[test]
fn golden_ids_are_well_formed_unique_ordered_and_cover_every_kind() {
    let registry = registry_golden();
    let problems = check_registry(&registry);
    assert!(
        problems.is_empty(),
        "golden problems:\n{}",
        problems.join("\n")
    );

    let ids: Vec<&str> = registry.rules.iter().map(|r| r.id.as_str()).collect();
    for expected in [
        "R-1.1-1",    // numbered item
        "R-2.3-1a",   // lettered sub-item
        "R-2.2-T1-1", // row of a section's first table
        "R-2.2-T2-1", // row of its second table, nested in an item
        "G-KEY",      // production (case-sensitive: G-KEY and G-key)
        "G-key",
        "G-TAG",     // production of §2.10
        "G-entry",   // production written over two lines
        "R-1.1-P2",  // normative paragraph after a Note and a list
        "R-2-P1",    // paragraph directly under a chapter heading
        "R-2.5-3",   // first item of a list that restarts at 1
        "R-2.10-1",  // section 2.10, sorted after 2.9
        "R-29-T1-1", // row of a chapter-level table
        "R-29.1-2",  // last in-scope rule
        "R-1.3-P1",  // paragraph whose second line is unindented
        "R-1.3-P2",  // bullet item continued on an indented line
        "R-1.3-P3",  // bullet item continued on a lazy line
        "R-1.3-P4",  // one-line bullet item
        "R-1.3-P5",  // block quote with a lazy line
        "R-1.3-1",   // item continued on a lazy line
        "R-1.3-2",   // item with an indented paragraph and a lazy line
    ] {
        assert!(ids.contains(&expected), "the golden lacks {expected}");
    }
    for kind in common::KINDS {
        assert!(
            registry.rules.iter().any(|r| r.kind == kind),
            "the golden has no rule of kind {kind}"
        );
    }
}

/// Every sidecar `heading` is the text of its section's heading line after
/// the `#` marks, and starts with the section number.
#[test]
fn golden_headings_are_the_section_headings() {
    let spec = fixture_text("mini-spec.md");
    let headings: Vec<&str> = spec
        .lines()
        .filter(|l| l.starts_with('#'))
        .filter_map(|l| l.trim_start_matches('#').strip_prefix(' '))
        .collect();
    for rule in parse_sidecar_golden().rules {
        assert!(
            headings.contains(&rule.heading.as_str()),
            "{}: heading `{}` is not a heading of the fixture",
            rule.id,
            rule.heading
        );
        let rest = rule
            .heading
            .strip_prefix(rule.section.as_str())
            .unwrap_or_else(|| panic!("{}: heading does not start with its section", rule.id));
        assert!(
            rest.starts_with(' ') || rest.starts_with(". "),
            "{}: heading `{}` does not belong to section {}",
            rule.id,
            rule.heading,
            rule.section
        );
    }
}
