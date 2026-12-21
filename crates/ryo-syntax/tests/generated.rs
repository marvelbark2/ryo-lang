//! The generated kinds and accessors are current, and the kinds match the
//! productions of the grammar one to one (task T-FE-01).
//!
//! `UPDATE_GENERATED=1 cargo test -p ryo-syntax --test generated` rewrites
//! the generated files from `src/kinds/syntax.desc`.

#![forbid(unsafe_code)]

mod codegen;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use ryo_syntax::SyntaxKind;
use ryo_syntax::kinds::{KindClass, PRODUCTIONS, Realisation, TokenClass, WordClass};

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = crate_dir().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

fn model() -> codegen::Model {
    let desc = codegen::parse(&read("src/kinds/syntax.desc")).unwrap_or_else(|e| panic!("{e}"));
    codegen::Model::new(desc).unwrap_or_else(|e| panic!("syntax.desc: {e}"))
}

/// Compares a checked-in file with what the description generates, and
/// rewrites it when `UPDATE_GENERATED` is set.
fn check_current(rel: &str, want: &str) {
    let path = crate_dir().join(rel);
    let have = std::fs::read_to_string(&path).unwrap_or_default();
    if have == want {
        return;
    }
    if std::env::var_os("UPDATE_GENERATED").is_some() {
        std::fs::write(&path, want).unwrap_or_else(|e| panic!("writing {}: {e}", path.display()));
        return;
    }
    let line = have
        .lines()
        .zip(want.lines())
        .position(|(a, b)| a != b)
        .map_or(0, |i| i + 1);
    panic!(
        "{rel} is stale (first difference at line {line}); run \
         `UPDATE_GENERATED=1 cargo test -p ryo-syntax --test generated` and commit the result"
    );
}

#[test]
fn generated_kinds_are_current() {
    check_current("src/kinds/generated.rs", &codegen::gen_kinds(&model()));
}

#[test]
fn generated_accessors_are_current() {
    let m = model();
    let ast = codegen::gen_ast(&m).unwrap_or_else(|e| panic!("{e}"));
    check_current("src/ast/generated.rs", &ast);
}

/// The `G-*` productions of `spec/rules.json`: id → (section, text hash).
fn rule_productions() -> BTreeMap<String, (String, String)> {
    let json: serde_json::Value =
        serde_json::from_str(&read("../../spec/rules.json")).expect("rules.json parses");
    assert_eq!(json["format"], 1, "rules.json format");
    let mut out = BTreeMap::new();
    for r in json["rules"].as_array().expect("rules is an array") {
        let id = r["id"].as_str().expect("id");
        if !id.starts_with("G-") {
            continue;
        }
        assert_eq!(r["kind"], "production", "{id} is a production");
        let section = r["section"].as_str().expect("section").to_string();
        let hash = r["text_sha256"].as_str().expect("text_sha256").to_string();
        assert!(
            out.insert(id.to_string(), (section, hash)).is_none(),
            "{id} twice in rules.json"
        );
    }
    out
}

#[test]
fn productions_match_the_rules_one_to_one() {
    let rules = rule_productions();
    let m = model();
    let mut desc = BTreeMap::new();
    for p in &m.desc.prods {
        assert!(
            desc.insert(p.id.clone(), (p.section.clone(), p.sha.clone()))
                .is_none(),
            "{} twice",
            p.id
        );
    }
    let only_rules: Vec<_> = rules.keys().filter(|k| !desc.contains_key(*k)).collect();
    let only_desc: Vec<_> = desc.keys().filter(|k| !rules.contains_key(*k)).collect();
    assert!(
        only_rules.is_empty(),
        "productions with no kind (add them to syntax.desc): {only_rules:?}"
    );
    assert!(
        only_desc.is_empty(),
        "kinds for productions the grammar does not have: {only_desc:?}"
    );
    for (id, (section, hash)) in &rules {
        let (s, h) = &desc[id];
        assert_eq!(s, section, "{id}: section");
        assert_eq!(
            h, hash,
            "{id} changed in the specification: review its kind and accessors, then update sha="
        );
    }
    // The compiled table agrees with the description, in the same order.
    assert_eq!(PRODUCTIONS.len(), m.desc.prods.len());
    for (compiled, p) in PRODUCTIONS.iter().zip(&m.desc.prods) {
        assert_eq!(
            (compiled.id, compiled.name, compiled.text_sha256),
            (p.id.as_str(), p.name.as_str(), p.sha.as_str())
        );
        assert_eq!(
            compiled.kind.production().map(|q| q.id),
            Some(compiled.id),
            "{}: kind maps back",
            compiled.id
        );
    }
    // Every production of §3 is there: 130 of §3.2 to §3.8, 18 of §2.
    let s3 = PRODUCTIONS
        .iter()
        .filter(|p| p.section.starts_with("3."))
        .count();
    let s2 = PRODUCTIONS
        .iter()
        .filter(|p| p.section.starts_with("2."))
        .count();
    assert_eq!(s3 + s2, rules.len());
    assert!(
        PRODUCTIONS
            .iter()
            .filter(|p| p.section.starts_with("2."))
            .all(|p| matches!(p.realisation, Realisation::Token | Realisation::Fragment))
    );
}

/// The kinds that are neither a production nor a token of §2 and §3.1.
const EXTRAS: [&str; 10] = [
    "STRING_START",
    "SQL_START",
    "SH_START",
    "STRING_PART",
    "STRING_END",
    "ERROR_TOKEN",
    "EOF",
    "ERROR",
    "TEMPLATE",
    "TEMPLATE_HOLE",
];

/// The token classes named in §3.1, in its order.
const CLASSES: [&str; 21] = [
    "NEWLINE",
    "LOWER",
    "UPPER",
    "INT",
    "DECIMAL",
    "FLOAT",
    "DURATION",
    "SIZE",
    "STRING",
    "RAW_STRING",
    "SQL",
    "SH",
    "REGEX",
    "CRON",
    "PATH",
    "DOC",
    "HTML_NAME",
    "ATTR_NAME",
    "TEXT",
    "RAW_TEXT",
    "COMMENT",
];

/// The operators and punctuation of §2.8.
const OPERATORS: &str = "+ - * / % == != < <= > >= && || ! ?? ?. ? . .. ..< ... .{ = += -= *= /= %= => -> : , ; | ( ) [ ] { } _";

#[test]
fn every_kind_is_a_production_a_token_of_the_specification_or_an_allowed_extra() {
    let mut extras = BTreeSet::new();
    let mut classes = Vec::new();
    let mut operators = BTreeSet::new();
    let mut words: BTreeMap<&str, usize> = BTreeMap::new();
    for &k in SyntaxKind::all() {
        match k.class() {
            KindClass::Token(TokenClass::Class) => classes.push(k.name()),
            KindClass::Token(TokenClass::Punct) => {
                operators.insert(k.fixed_text().expect("operators have text"));
            }
            KindClass::Token(TokenClass::Markup) => assert!(k.fixed_text().is_some()),
            KindClass::Token(TokenClass::Word(w)) => {
                let class = match w {
                    WordClass::Reserved => "reserved",
                    WordClass::Header => "header",
                    WordClass::Body => "body",
                };
                *words.entry(class).or_default() += 1;
                let text = k.fixed_text().expect("words have text");
                assert_eq!(SyntaxKind::word(text), Some(k));
                // Near misses are no words: a prefix, a longer name, another case.
                assert_eq!(
                    SyntaxKind::word(&text[..text.len() - 1]).filter(|w| *w == k),
                    None
                );
                assert_eq!(SyntaxKind::word(&format!("{text}x")), None, "{text}x");
                assert_eq!(SyntaxKind::word(&text.to_uppercase()), None);
            }
            KindClass::Token(TokenClass::Extra) => {
                extras.insert(k.name());
            }
            KindClass::Node | KindClass::Abstract => {
                if k.production().is_none() {
                    extras.insert(k.name());
                }
            }
        }
    }
    assert_eq!(
        extras,
        EXTRAS.into_iter().collect(),
        "the kinds the grammar does not name"
    );
    assert_eq!(classes, CLASSES, "the token classes of §3.1");
    assert_eq!(
        operators,
        OPERATORS.split(' ').collect(),
        "the operators of §2.8"
    );
    assert_eq!(
        words,
        BTreeMap::from([("reserved", 22), ("header", 21), ("body", 8)]),
        "the words of §2.5"
    );
    // Productions realised as tokens name the token kind itself.
    for p in &PRODUCTIONS {
        assert_eq!(
            p.kind.is_token(),
            p.realisation == Realisation::Token,
            "{}",
            p.id
        );
        assert_eq!(
            p.kind.is_node(),
            matches!(p.realisation, Realisation::Node | Realisation::Wrap),
            "{}",
            p.id
        );
    }
}

#[test]
fn every_production_of_section_3_has_an_accessor_or_a_named_exemption() {
    let m = model();
    let missing = m.missing_accessors(&read("src/ast/generated.rs"));
    assert!(
        missing.is_empty(),
        "productions of §3 with no accessor type: {missing:?}"
    );
    let exempt: BTreeSet<_> = m
        .desc
        .prods
        .iter()
        .filter(|p| p.exempt)
        .map(|p| p.name.as_str())
        .collect();
    // The three inline productions, read through the nodes that hold their
    // elements (`separators` fields, `Suffix`, `Element`); the separators
    // `sep` and `isep` have token wrappers like any other choice of tokens.
    assert_eq!(exempt, BTreeSet::from(["content", "seps", "suffix"]));
}

#[test]
fn kinds_fit_the_tree_encoding_and_round_trip() {
    let tokens = SyntaxKind::all().iter().filter(|k| k.is_token()).count();
    let nodes = SyntaxKind::all().iter().filter(|k| k.is_node()).count();
    assert!(
        tokens <= 256 && nodes <= 256,
        "{tokens} token kinds, {nodes} node kinds"
    );
    for (i, &k) in SyntaxKind::all().iter().enumerate() {
        assert_eq!(usize::from(k.index()), i);
        assert_eq!(SyntaxKind::from_index(k.index()), Some(k));
        assert_eq!(SyntaxKind::from_name(k.name()), Some(k));
        assert_eq!(format!("{k:?}"), k.name());
    }
    assert_eq!(SyntaxKind::from_index(SyntaxKind::COUNT as u16), None);
}

#[test]
fn the_t_macro_names_fixed_text_kinds() {
    use ryo_syntax::T;
    assert_eq!(T![fn], SyntaxKind::FN_KW);
    assert_eq!(T![table], SyntaxKind::TABLE_KW);
    assert_eq!(T![=>], SyntaxKind::FAT_ARROW);
    assert_eq!(T!['{'], SyntaxKind::L_BRACE);
    assert_eq!(T![".{"], SyntaxKind::DOT_L_BRACE);
    assert_eq!(T![..<], SyntaxKind::DOT_DOT_LT);
    assert_eq!(T![?.], SyntaxKind::QUESTION_DOT);
    assert_eq!(T![_], SyntaxKind::UNDERSCORE);
    for &k in SyntaxKind::all() {
        if let Some(text) = k.fixed_text() {
            assert!(k.is_token(), "{k:?}");
            assert!(!text.is_empty());
        }
    }
}
