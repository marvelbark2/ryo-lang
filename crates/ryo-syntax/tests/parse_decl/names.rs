//! Names and words (§2.4, §2.5) by the places of a declaration: which word
//! is a name, a label or neither.

use crate::common::check::{assert_files, assert_rules, errors, parse_file};
use crate::support::FILE;
use ryo_syntax::SyntaxKind as K;

/// The reserved words (§2.5(1)).
const RESERVED: [&str; 22] = [
    "let", "var", "fn", "return", "if", "else", "for", "in", "while", "break", "continue", "match",
    "is", "true", "false", "null", "throw", "catch", "require", "defer", "parallel", "it",
];

/// The header words (§2.5(2)).
const HEADER: [&str; 21] = [
    "use", "pub", "private", "cached", "type", "enum", "error", "table", "group", "with",
    "context", "job", "on", "client", "test", "get", "post", "put", "patch", "delete", "ws",
];

/// The body words (§2.5(3)).
const BODY: [&str; 8] = [
    "index", "unique", "key", "cascade", "via", "policy", "state", "as",
];

/// Places for a `LOWER`, with `@` for the name.
const PLACES: [&str; 17] = [
    "use @",
    "use a.@.{ b }",
    "use a.{ @, b }",
    "let @ = 1",
    "let @: int = 1",
    "fn @() {}",
    "fn a(@: int) {}",
    "error A(a: int, @: int) -> 400",
    "enum A { @ }",
    "enum A { @(a: int), b }",
    "table A { a: int, index(@) }",
    "table A { a: int, unique(a, @) }",
    "table A { a: id via @ }",
    "get \"/a\"(@: int) => a",
    "context @: A {}",
    "client @ { fn @() = get \"/\" }",
    "on A(@) {}",
];

/// Places for a `label`: a field, a column and an entry of a projection.
const LABELS: [&str; 6] = [
    "type A { @: int }",
    "type A { @?: int }",
    "type A = { a: int, @: int }",
    "table A { @: int }",
    "table A { a: int, @: int unique }",
    "type A = B.{ a, @, c }",
];

fn rules_at(place: &str, name: &str) -> Vec<&'static str> {
    let parse = parse_file(&place.replace('@', name));
    errors(&parse).into_iter().map(|(rule, _)| rule).collect()
}

/// §2.5(2), (3): outside its position a header or body word is an ordinary
/// name, so it stands wherever a `LOWER` does.
#[test]
fn a_word_of_a_header_or_a_body_is_a_name_elsewhere() {
    for word in HEADER.iter().chain(&BODY) {
        for place in PLACES.iter().chain(&LABELS) {
            assert_eq!(rules_at(place, word), [""; 0], "{word} in {place}");
        }
        // As the function of a route, after `=>` and after a `.`.
        for place in ["get \"/a\" => @", "get \"/a\" => a.@.b", "job @() {}"] {
            assert_eq!(rules_at(place, word), [""; 0], "{word} in {place}");
        }
    }
}

/// §2.5(1): a reserved word is no name, but a label. After a `.` it breaks
/// the grammar alone.
#[test]
fn a_reserved_word_is_a_label_and_no_name() {
    for word in RESERVED {
        for place in LABELS {
            assert_eq!(rules_at(place, word), [""; 0], "{word} in {place}");
        }
        for place in PLACES {
            let expected = if place.contains(".@") {
                "G-program"
            } else {
                "R-2.5-1"
            };
            let found = rules_at(place, word);
            assert!(
                !found.is_empty() && found.iter().all(|r| *r == expected),
                "{word} in {place}: {found:?}"
            );
        }
    }
}

/// §2.4(1) to (3): the wildcard, a name that is none, and a name of the
/// wrong case, in the place of a name and of a label.
#[test]
fn what_looks_like_a_name_breaks_its_rule() {
    for place in PLACES.iter().chain(&LABELS) {
        let expect = |name: &str, rule: &str| {
            let found = rules_at(place, name);
            assert!(
                !found.is_empty() && found.iter().all(|r| *r == rule),
                "{name} in {place}: {found:?}"
            );
        };
        expect("_", "R-2.4-1");
        expect("myName", "R-2.4-2");
        expect("MY_NAME", "R-2.4-2");
        // Where either case is right, an `UPPER` is.
        let either = place.starts_with("fn @") || place.contains(".{ @") || place.contains("via @");
        if either && !place.starts_with("type") {
            assert_eq!(rules_at(place, "Name"), [""; 0], "{place}");
        } else {
            expect("Name", "R-2.4-3");
        }
    }
}

/// Declarations whose expressions are literals and whose blocks are empty.
const TEXTS: [&str; 15] = [
    "use a.b.{C, d}",
    "pub let a: map<str, [B]>(1..2, c: 1)? = 1",
    "pub fn a<T, U>(b: T = 1, c: (int, A) -> B?) -> { d: int } {}",
    "type A<T> {\n  b: c.D\n  e?: int = 1, ...F\n  g: H.{ i, j?, k.{ l } }\n}",
    "type A = B",
    "enum A<T> { b, c(d: int, e: F), g }",
    "error A(b: int) -> 400",
    "table A as \"b\" {\n  c: int key\n  d: E? = 1 via F as \"g\"\n  h: id via i cascade\n  \
     index(c, d)\n  policy read = 1\n}",
    "get \"/a/{b}\"(b: int in 1 = 2, c: D) with {} => f.g",
    "group \"/a\" with {} {\n  get \"/c\" => d\n  group { put \"/e\" => f }\n}",
    "context a: b.C {}",
    "job a(b: int = 1) with {} {}",
    "on a.B(c) with {} {}",
    "on A with {} => c.d",
    "client a with {} {\n  fn c(d: int) -> E = get \"/f\" with {}\n  fn h() = put \"/i\"\n}",
];

/// §2.4(1), (2): a wrong name in the place of any name breaks its own rule
/// and no other. What follows it, a word such as `as` or `with` too, is read
/// as it is after a right one.
#[test]
fn a_wrong_name_hides_nothing_after_it() {
    for text in TEXTS {
        let whole = parse_file(text);
        assert_eq!(errors(&whole), [], "{text}");
        let names = whole.syntax().tokens().filter(|t| {
            let action = t.parent().kind() == K::POLICY_DECL;
            matches!(t.kind(), K::LOWER | K::UPPER) && !action
        });
        for name in names {
            for (wrong, rule) in [
                ("_", "R-2.4-1"),
                ("myName", "R-2.4-2"),
                ("MY_NAME", "R-2.4-2"),
            ] {
                let mut text = text.to_owned();
                text.replace_range(name.text_range().to_usize(), wrong);
                let parse = parse_file(&text);
                assert_eq!(errors(&parse), [(rule, wrong.to_owned())], "{text:?}");
            }
        }
    }
}

/// §2.5(3), §3.9(9): in a table a body word begins its declaration unless a
/// `:` follows it, and after a column's type it is a modifier.
#[test]
fn a_body_word_by_what_follows_it() {
    assert_files(&[
        (
            "table A {\n  index: int unique\n  unique: int key\n  policy: str via index\n  \
             key: int cascade\n  via: int as \"as\"\n  as: int\n  cascade: int\n  state: int\n  \
             index(index, unique, policy)\n  unique(key)\n  policy read = key\n}",
            "ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE \
             COLUMN[LOWER COLON LOWER UNIQUE_KW] NEWLINE COLUMN[LOWER COLON LOWER KEY_KW] NEWLINE \
             COLUMN[LOWER COLON LOWER COLUMN_MOD[VIA_KW LOWER]] NEWLINE \
             COLUMN[LOWER COLON LOWER CASCADE_KW] NEWLINE \
             COLUMN[LOWER COLON LOWER COLUMN_MOD[AS_KW STRING]] NEWLINE \
             COLUMN[LOWER COLON LOWER] NEWLINE COLUMN[LOWER COLON LOWER] NEWLINE \
             COLUMN[LOWER COLON LOWER] NEWLINE \
             INDEX_DECL[INDEX_KW L_PAREN LOWER COMMA LOWER COMMA LOWER R_PAREN] NEWLINE \
             UNIQUE_DECL[UNIQUE_KW L_PAREN LOWER R_PAREN] NEWLINE \
             POLICY_DECL[POLICY_KW LOWER EQ LOWER] NEWLINE R_BRACE]]",
        ),
        // `with` is a word of a header alone, and `as` of a table's.
        (
            "type A { with: int, as: with.B }",
            "ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE FIELD[LOWER COLON LOWER] COMMA \
             FIELD[LOWER COLON QUAL_UPPER[LOWER DOT UPPER]] R_BRACE]]]",
        ),
    ]);
    assert_rules(&[
        // In the body of a type they are no words.
        (FILE, "type A { index(a) }", "G-program"),
        (FILE, "type A { b: int key }", "G-program"),
        (FILE, "type A as \"b\" {}", "G-program"),
        (FILE, "enum A as \"b\" { c }", "G-program"),
        (FILE, "table A { key(b) }", "G-program"),
        (FILE, "table A { index }", "G-program"),
        (FILE, "table A { index?: int }", "G-program"),
        (FILE, "table A with { a: 1 } {}", "G-program"),
    ]);
}

/// §3.4: the words of the built-in types are names everywhere else.
#[test]
fn the_word_of_a_built_in_type_is_a_name() {
    for word in ["id", "date", "time", "map", "int", "query", "void"] {
        for place in PLACES.iter().chain(&LABELS) {
            assert_eq!(rules_at(place, word), [""; 0], "{word} in {place}");
        }
    }
}
