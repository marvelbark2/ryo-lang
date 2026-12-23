//! Noise: every signature of the library with bytes deleted, inserted,
//! swapped and doubled. What `ryo-sig` still accepts is given to the reader,
//! which must not panic, and whose every range, in what it returns and in
//! what it refuses, lies in the entry's line on boundaries of characters. The
//! same for the definitions of types.
//!
//! The changes are the same in every run.

use super::support::{PRELUDE, TYPES, native};
use ryo_base::TextRange;
use ryo_sema::sig::{DefinitionNode, Signature, Signatures};
use ryo_sig::{Definition, Entry, Function, Implementation, Library, Namespace, std_library};
use ryo_syntax::ast::{AstElement, AstNode};
use std::collections::BTreeMap;
use std::mem::discriminant;

/// What is inserted: the characters and the words a signature is made of,
/// what could end it early, half a character and white space.
const ALPHABET: &[&[u8]] = &[
    b"|",
    b"<",
    b">",
    b"(",
    b")",
    b"[",
    b"]",
    b"{",
    b"}",
    b",",
    b":",
    b";",
    b"=",
    b"?",
    b".",
    b"\"",
    b"'",
    b"\\",
    b"-",
    b" ",
    b"\t",
    b"a",
    b"T",
    b"_",
    b"\xC3",
    b"#",
    b"//",
    b" | ",
    b", ",
    b" {}; fn g() -> int",
    b": number",
    b"type<T>",
    b"job",
    b"in",
    b"\xC3\xA9",
    b"->",
    b"..<",
];

/// Signatures with what the library has little of. Their choices name types
/// of [`TYPES`].
const MORE: &[&str] = &[
    "fn f<T: number, K>(x: T, y: bytes | Spares | map<K, str> = null, n: int = 1) -> [T]?",
    "fn f<T, K>(t: type<T>, x: str, k: type<K>, y: Knot | Yarn | str(re\"a|b\")) -> T",
    "fn f(j: job, x: html | str = \"é|\", ...job, body: () -> void) -> void",
    "fn f<T: table>(var xs: [{ a: str, b?: T }], y: (T, int) -> Yarn.{ colour }) -> { a: T }",
];

/// The changes of `line` from its byte `from` on, one after another.
fn changes(line: &str, from: usize) -> Vec<Vec<u8>> {
    let bytes = line.as_bytes();
    let mut found = Vec::new();
    for at in from..bytes.len() {
        let mut deleted = bytes.to_vec();
        deleted.remove(at);
        found.push(deleted);
        let mut doubled = bytes.to_vec();
        doubled.insert(at, bytes[at]);
        found.push(doubled);
        if at + 1 < bytes.len() {
            let mut swapped = bytes.to_vec();
            swapped.swap(at, at + 1);
            found.push(swapped);
        }
        // Three at each place; every one in turn.
        for step in [0, 13, 26] {
            let more = ALPHABET[(at + step) % ALPHABET.len()];
            found.push([&bytes[..at], more, &bytes[at..]].concat());
        }
    }
    // A second change on top of every fifth of these.
    let twice: Vec<Vec<u8>> = found
        .iter()
        .step_by(5)
        .enumerate()
        .map(|(i, line)| {
            let at = from + (i * 7) % (line.len() - from);
            let mut line = line.clone();
            match i % 3 {
                0 => {
                    line.remove(at);
                }
                1 => {
                    let more = ALPHABET[i % ALPHABET.len()];
                    line.splice(at..at, more.iter().copied());
                }
                _ => {
                    let other = from + (i * 13) % (line.len() - from);
                    line.swap(at, other);
                }
            }
            line
        })
        .collect();
    found.extend(twice);
    found
}

/// Every range that `signature` gives.
fn ranges(signature: &Signature<'_>) -> Vec<TextRange> {
    let mut found = Vec::new();
    for t in signature.type_params() {
        found.push(t.range);
        found.extend(t.bound.map(|b| b.range));
    }
    for p in signature.params() {
        found.push(p.range);
        found.extend(p.name_range);
        for m in &p.members {
            found.push(m.range);
            let element = m.ty.syntax_element();
            found.push(signature.manifest_range(element.text_range()));
            found.push(signature.manifest_range(element.full_range()));
        }
    }
    for element in signature.declaration().syntax().descendants_with_tokens() {
        found.push(signature.manifest_range(element.text_range()));
        found.push(signature.manifest_range(element.full_range()));
    }
    found
}

/// What became of the changed lines.
#[derive(Default)]
struct Outcome {
    refused_before: usize,
    read: usize,
    refused: BTreeMap<String, usize>,
}

/// Reads the entry `line` of a file with this header, beside [`TYPES`] if
/// `types`.
fn feed(header: &str, line: &str, details: &str, types: bool, outcome: &mut Outcome) {
    let text = format!("{header}\n\n{line}\n{details}");
    let files = [("t.sig", &*text), ("types.sig", TYPES)];
    let files = files.into_iter().take(1 + usize::from(types));
    let Ok(library) = Library::parse(files) else {
        outcome.refused_before += 1;
        return;
    };
    let from = text.find(line).unwrap();
    let inside = |range: TextRange| {
        assert!(
            range.start() as usize >= from && range.end() as usize <= from + line.len(),
            "{range:?} is outside of {line:?}"
        );
        assert!(
            text.get(range.to_usize()).is_some(),
            "{range:?} in {line:?}"
        );
    };
    let read = Signatures::new(&library);
    for (id, signature) in read.signatures() {
        match signature {
            Ok(signature) => {
                outcome.read += 1;
                ranges(signature).into_iter().for_each(inside);
                let Some(Entry::Function(function)) = library.entry(id) else {
                    unreachable!("a function was read");
                };
                same_split(&text, function, signature);
            }
            Err(error) => {
                inside(error.range());
                let place = library.modules()[0].line_column(error.range().start());
                assert_eq!((error.line(), error.column()), place, "{line:?}");
                assert!(!error.to_string().is_empty());
                let kind = format!("{:?}", error.kind());
                let kind = kind.split([' ', '(', '{']).next().unwrap().to_owned();
                *outcome.refused.entry(kind).or_default() += 1;
            }
        }
    }
}

/// Asserts that a signature that was read has the parameters and the result
/// that `ryo-sig` found.
fn same_split(text: &str, function: &Function<'_>, signature: &Signature<'_>) {
    let line = function.declaration();
    let nodes = signature.params().iter().filter(|p| p.node.is_some());
    let in_the_tree = signature
        .declaration()
        .params()
        .map_or(0, |p| p.params().count());
    assert_eq!(nodes.count(), in_the_tree, "{line:?}");
    for (p, split) in signature.params().iter().zip(function.params()) {
        assert_eq!(
            (p.range, discriminant(&p.form)),
            (split.range, discriminant(&split.form))
        );
        if let Some(node) = &p.node {
            let range = signature.manifest_range(node.syntax().text_range());
            let start = p.name_range.expect("a name").start();
            let end = match p.members.first() {
                Some(first) if node.eq().is_none() => first.range.end(),
                _ => p.range.end(),
            };
            assert_eq!(range, TextRange::new(start, end), "{line:?}");
            if p.members.is_empty() {
                assert_eq!(node.syntax().text(), &text[range.to_usize()], "{line:?}");
            }
        }
    }
    let result = signature.result().syntax_element().text_range();
    assert_eq!(
        signature.manifest_range(result),
        function.result_range(),
        "{line:?}"
    );
}

#[test]
fn a_changed_signature_is_read_or_refused_in_its_own_line() {
    let mut outcome = Outcome::default();
    for module in std_library().unwrap().modules() {
        for function in module.functions() {
            let header = match module.namespace() {
                Namespace::Module { .. } => "module std.t",
                Namespace::Prelude { .. } => "prelude t",
            };
            let details = match function.implementation() {
                Implementation::Prelude => PRELUDE.to_owned(),
                _ => native("t_entry"),
            };
            let line = function.declaration();
            let from = line.len() - function.signature().len();
            for changed in changes(line, from) {
                if let Ok(changed) = String::from_utf8(changed) {
                    feed(header, &changed, &details, false, &mut outcome);
                }
            }
        }
    }
    for line in MORE {
        feed("prelude t", line, &native("t_entry"), true, &mut outcome);
        for changed in changes(line, "fn f".len()) {
            if let Ok(changed) = String::from_utf8(changed) {
                feed(
                    "prelude t",
                    &changed,
                    &native("t_entry"),
                    true,
                    &mut outcome,
                );
            }
        }
    }
    // The noise reaches the reader, and most of its refusals.
    assert!(outcome.read > 1_000, "{} read", outcome.read);
    assert!(outcome.refused_before > 1_000);
    assert!(outcome.refused.len() >= 15, "{:?}", outcome.refused);
    for kind in ["Syntax", "ChoiceSpacing", "Comment", "TextAfterEntry"] {
        assert!(outcome.refused.contains_key(kind), "{:?}", outcome.refused);
    }
}

#[test]
fn a_changed_definition_is_read_or_refused_in_its_own_line() {
    let mut read = [0; 4];
    let mut refused = 0;
    let types = Library::parse([("types.sig", TYPES)]).unwrap();
    let libraries = [std_library().unwrap(), &types];
    let modules = libraries.into_iter().flat_map(|l| l.modules());
    for entry in modules.flat_map(|m| m.types()) {
        if matches!(entry.definition(), Definition::Opaque(_)) {
            continue;
        }
        let line = entry.declaration();
        for changed in changes(line, 0) {
            let Ok(changed) = String::from_utf8(changed) else {
                continue;
            };
            let text = format!("prelude t\n\n{changed}\n");
            let Ok(library) = Library::parse([("t.sig", &*text)]) else {
                continue;
            };
            let from = text.find(&changed).unwrap();
            let inside = |range: TextRange| {
                let range = range.to_usize();
                assert!(
                    range.start >= from && range.end <= from + changed.len(),
                    "{range:?} is outside of {changed:?}"
                );
                assert!(text.get(range).is_some(), "{changed:?}");
            };
            for (id, definition) in Signatures::new(&library).definitions() {
                let definition = match definition {
                    Ok(definition) => definition,
                    Err(error) => {
                        inside(error.range());
                        refused += 1;
                        continue;
                    }
                };
                let Some(Entry::Type(split)) = library.entry(id) else {
                    unreachable!("a type was read");
                };
                // The parser and the split find the same sort of declaration.
                let (sort, node) = match (definition.node(), split.definition()) {
                    (DefinitionNode::Type(d), Definition::Alias) if d.aliased().is_some() => {
                        (0, d.syntax())
                    }
                    (DefinitionNode::Type(d), Definition::Record) if d.body().is_some() => {
                        (1, d.syntax())
                    }
                    (DefinitionNode::Enum(d), Definition::Enum) => (2, d.syntax()),
                    (DefinitionNode::Error(d), Definition::Error) => (3, d.syntax()),
                    (_, other) => panic!("{changed:?} is {other:?} to `ryo-sig`"),
                };
                read[sort] += 1;
                for element in node.descendants_with_tokens() {
                    inside(definition.manifest_range(element.full_range()));
                }
            }
        }
    }
    assert!(read.iter().all(|n| *n > 50), "{read:?}");
    assert!(refused > 1_000, "{refused}");
}
