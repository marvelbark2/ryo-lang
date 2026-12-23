//! What the reader returns for an entry.

use super::support::{TYPES, id, library, part, written};
use ryo_base::TextRange;
use ryo_sema::sig::{Bound, BoundWord, DefinitionNode, Signature, SignatureParam, Signatures};
use ryo_sig::{EntryId, Namespace, ParamForm, Type};
use ryo_syntax::ast::{AstElement, AstNode, AstToken};
use ryo_syntax::tree::SyntaxElement;

/// Reads the one entry `f` of `text`, a part `t`, and passes it on.
#[track_caller]
fn read(text: &str, check: impl FnOnce(&Signature<'_>)) {
    let library = library(&[("t.sig", text), ("types.sig", TYPES)]);
    let read = Signatures::new(&library);
    match read.signature(id("f")).expect("the entry f") {
        Ok(signature) => check(signature),
        Err(e) => panic!("{text}\n{e}"),
    }
}

/// The text of the manifest at `range`.
#[track_caller]
fn at(text: &str, range: TextRange) -> &str {
    text.get(range.to_usize()).expect("a range of the text")
}

#[test]
fn bounds_and_choices_come_back_with_their_words_types_and_ranges() {
    let text = part(
        "fn f<T: number, K>(x: T, key: K, data: bytes(1..5) | map<K, str> | Reel = b, n: int = 1) -> [T]?",
    );
    read(&text, |f| {
        // What stands between `<` and `>`.
        let [t, k] = f.type_params() else {
            panic!("{:?}", f.type_params());
        };
        assert_eq!((t.name, at(&text, t.range)), ("T", "T"));
        let Some(Bound { word, range, .. }) = t.bound else {
            panic!("{t:?}");
        };
        assert_eq!((word, at(&text, range)), (BoundWord::Number, "number"));
        assert_eq!((k.name, at(&text, k.range), k.bound), ("K", "K", None));

        // What stands between `(` and `)`.
        let whole: Vec<_> = f.params().iter().map(|p| at(&text, p.range)).collect();
        assert_eq!(
            whole,
            [
                "x: T",
                "key: K",
                "data: bytes(1..5) | map<K, str> | Reel = b",
                "n: int = 1"
            ]
        );
        let names: Vec<_> = f.params().iter().map(|p| p.name.unwrap()).collect();
        assert_eq!(names, ["x", "key", "data", "n"]);
        for param in f.params() {
            assert_eq!(param.form, ParamForm::Ordinary);
            assert_eq!(at(&text, param.name_range.unwrap()), param.name.unwrap());
            // The node is the whole parameter's: a default ends the choice's.
            let node = param.node.as_ref().unwrap();
            assert_eq!(f.manifest_range(node.syntax().text_range()), param.range);
        }

        // Every member of the choice, the first included, in place.
        let data = &f.params()[2];
        let members: Vec<_> = data.members.iter().map(|m| at(&text, m.range)).collect();
        assert_eq!(members, ["bytes(1..5)", "map<K, str>", "Reel"]);
        for member in &data.members {
            let element = member.ty.syntax_element();
            assert_eq!(f.manifest_range(element.text_range()), member.range);
            assert_eq!(written(&member.ty), at(&text, member.range));
        }
        assert_eq!(
            data.node.as_ref().unwrap().ty().as_ref(),
            Some(&data.members[0].ty)
        );
        let default = data.node.as_ref().unwrap().default().unwrap();
        let default = f.manifest_range(default.syntax_element().text_range());
        assert_eq!(at(&text, default), "b");
        for other in [0, 1, 3] {
            assert!(f.params()[other].members.is_empty());
        }

        // The result.
        let result = f.manifest_range(f.result().syntax_element().text_range());
        assert_eq!(at(&text, result), "[T]?");
    });
}

#[test]
fn every_bound_word_is_named_in_both_directions() {
    let words = [
        (BoundWord::Number, "number"),
        (BoundWord::Ordered, "ordered"),
        (BoundWord::Encodable, "encodable"),
        (BoundWord::Data, "data"),
        (BoundWord::Record, "record"),
        (BoundWord::Table, "table"),
        (BoundWord::Error, "error"),
    ];
    assert_eq!(BoundWord::ALL, words.map(|(word, _)| word));
    for (word, name) in words {
        assert_eq!(word.name(), name);
        assert_eq!(word.to_string(), name);
        assert_eq!(BoundWord::from_name(name), Some(word));
        let text = part(&format!("fn f<T: {name}>(x: T) -> T"));
        read(&text, |f| {
            assert_eq!(f.type_params()[0].bound.unwrap().word, word);
        });
    }
    assert_eq!(BoundWord::from_name("numbers"), None);
}

#[test]
fn the_receiver_that_is_updated_has_a_node_without_its_var() {
    let text = part("fn f<T>(var xs: [T], x: T) -> void");
    read(&text, |f| {
        let [xs, x] = f.params() else {
            panic!("{:?}", f.params());
        };
        assert_eq!(xs.form, ParamForm::UpdatedReceiver);
        assert_eq!(at(&text, xs.range), "var xs: [T]");
        assert_eq!(
            (xs.name, at(&text, xs.name_range.unwrap())),
            (Some("xs"), "xs")
        );
        let node = xs.node.as_ref().unwrap().syntax().text_range();
        assert_eq!(at(&text, f.manifest_range(node)), "xs: [T]");
        assert_eq!(x.form, ParamForm::Ordinary);
    });
}

/// The parameters of the entry `line`: the form of each, the text of its
/// node, and the index of the type parameter that it binds.
#[track_caller]
fn params(line: &str) -> Vec<(ParamForm, Option<String>, Option<usize>)> {
    let text = part(line);
    let mut found = Vec::new();
    read(&text, |f| {
        for p in f.params() {
            let node = p.node.as_ref().map(|n| {
                let range = f.manifest_range(n.syntax().text_range());
                at(&text, range).to_owned()
            });
            found.push((p.form, node, p.type_argument));
        }
        let ordinary = found.iter().filter(|(_, node, _)| node.is_some()).count();
        let in_the_tree = f.declaration().params().map_or(0, |p| p.params().count());
        assert_eq!(ordinary, in_the_tree, "{line}");
    });
    found
}

#[test]
fn special_parameters_have_no_node_wherever_they_stand() {
    use ParamForm::{ContextRest, Job, JobRest, Ordinary, TypeArgument};
    let node = |text: &str| (Ordinary, Some(text.to_owned()), None);
    let x = || node("x: str");
    let y = || node("y: int = 2");
    let t = |i| (TypeArgument, None, Some(i));
    let job = (Job, None, None);
    let rest = (JobRest, None, None);
    let context = (ContextRest, None, None);
    let body = || node("body: () -> T");

    assert_eq!(params("fn f<T>(t: type<T>) -> T"), [t(0)]);
    assert_eq!(params("fn f<T>(t: type<T>, x: str) -> T"), [t(0), x()]);
    assert_eq!(params("fn f<T>(x: str, t: type<T>) -> T"), [x(), t(0)]);
    assert_eq!(
        params("fn f<T, K>(k: type<K>, t: type<T>, x: str) -> T"),
        [t(1), t(0), x()]
    );
    assert_eq!(
        params("fn f<T, K>(x: str, t: type<T>, k: type<K>, y: int = 2) -> T"),
        [x(), t(0), t(1), y()]
    );
    assert_eq!(
        params("fn f(j: job, ...job) -> void"),
        [job.clone(), rest.clone()]
    );
    assert_eq!(
        params("fn f(j: job, x: str, y: int = 2, ...job) -> void"),
        [job.clone(), x(), y(), rest.clone()]
    );
    assert_eq!(
        params("fn f<T>(x: str, j: job, ...job, body: () -> T) -> T"),
        [x(), job, rest, body()]
    );
    assert_eq!(
        params("fn f<T>(...context, body: () -> T) -> T"),
        [context.clone(), body()]
    );
    assert_eq!(params("fn f(...context) -> void"), [context]);
    assert_eq!(params("fn f() -> void"), []);
    // A name that begins as the word does is a name.
    assert_eq!(params("fn f(vary: str) -> void"), [node("vary: str")]);
}

#[test]
fn a_position_maps_back_past_characters_of_many_bytes() {
    let text = part("fn f<T: record>(t: type<T>, x: str = \"é→\", y: html | str = \"ü\") -> [T]");
    read(&text, |f| {
        assert_eq!(at(&text, f.type_params()[0].bound.unwrap().range), "record");
        let y = &f.params()[2];
        assert_eq!(at(&text, y.members[1].range), "str");
        let node = y.node.as_ref().unwrap();
        let default = node.default().unwrap().syntax_element().text_range();
        assert_eq!(at(&text, f.manifest_range(default)), "\"ü\"");
        let result = f.result().syntax_element().text_range();
        assert_eq!(at(&text, f.manifest_range(result)), "[T]");
    });
}

#[test]
fn the_declaration_that_the_reader_wraps_maps_into_the_signature() {
    let text = part("fn f(x: str) -> str");
    read(&text, |f| {
        // The wrapper's own text is outside the manifest.
        let whole = f.manifest_range(f.declaration().syntax().text_range());
        assert_eq!(at(&text, whole), "(x: str) -> str");
        let body = f.declaration().body().unwrap();
        let body = f.manifest_range(body.syntax().text_range());
        assert_eq!((at(&text, body), body.start()), ("", whole.end()));
        assert_eq!(f.tree().text().len(), "fn f(x: str) -> str {}".len());
    });
}

#[test]
fn an_entry_is_read_once_and_found_by_its_id() {
    let text = format!(
        "{}\n{}",
        part("fn f(x: str) -> str"),
        "fn f(x: int) -> str\n    effects none\n    errors none\n    native t_f_int\n"
    );
    let library = library(&[("t.sig", &text), ("types.sig", TYPES)]);
    let read = Signatures::new(&library);
    let second = EntryId {
        overload: 1,
        ..id("f")
    };
    let first = read.signature(id("f")).unwrap().unwrap();
    assert!(std::ptr::eq(
        first,
        read.signature(id("f")).unwrap().unwrap()
    ));
    let other = read.signature(second).unwrap().unwrap();
    assert!(!std::ptr::eq(first, other));
    assert_eq!(
        other.params()[0].node.as_ref().unwrap().to_string().trim(),
        "x: int"
    );

    assert!(
        read.signature(EntryId {
            overload: 2,
            ..id("f")
        })
        .is_none()
    );
    assert!(read.signature(id("g")).is_none());
    let math = Namespace::Module { path: "std.t" };
    assert!(
        read.signature(EntryId {
            part: math,
            ..id("f")
        })
        .is_none()
    );
    // A type is no function, and a function no type.
    let yarn = EntryId {
        part: Namespace::Prelude { label: "types" },
        ..id("Yarn")
    };
    assert!(read.signature(yarn).is_none());
    assert!(read.definition(yarn).is_some());
    assert!(read.definition(id("f")).is_none());
}

#[test]
fn threads_share_what_is_read() {
    fn shared<T: Send + Sync>(_: &T) {}
    let text = part("fn f<T: data>(x: T, y: bytes | Spares) -> str");
    let library = library(&[("t.sig", &text), ("types.sig", TYPES)]);
    let read = Signatures::new(&library);
    shared(&read);
    let found: Vec<usize> = std::thread::scope(|s| {
        let threads: Vec<_> = (0..4)
            .map(|_| {
                s.spawn(|| std::ptr::from_ref(read.signature(id("f")).unwrap().unwrap()).addr())
            })
            .collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert!(found.iter().all(|at| *at == found[0]));
}

// ── Definitions ─────────────────────────────────────────────────────────────

#[test]
fn definitions_are_read_as_they_stand() {
    let library = library(&[("types.sig", TYPES)]);
    let read = Signatures::new(&library);
    let defined: Vec<&str> = read.definitions().map(|(id, _)| id.name).collect();
    assert!(
        !defined.contains(&"Reel") && !defined.contains(&"Bobbin"),
        "{defined:?}"
    );
    assert_eq!(defined.len(), 21, "{defined:?}");
    for (id, definition) in read.definitions() {
        let definition = definition.unwrap_or_else(|e| panic!("{e}"));
        let entry = library.entry(id).unwrap();
        let (name, whole) = match definition.node() {
            DefinitionNode::Type(d) => (d.name(), d.syntax().text_range()),
            DefinitionNode::Enum(d) => (d.name(), d.syntax().text_range()),
            DefinitionNode::Error(d) => (d.name(), d.syntax().text_range()),
        };
        let name = name.unwrap();
        assert_eq!(name.text(), id.name);
        assert_eq!(
            definition.manifest_range(name.text_range()),
            entry.name_range()
        );
        assert_eq!(definition.manifest_range(whole), entry.declaration_range());
    }
}

#[test]
fn a_part_of_a_definition_maps_to_the_manifest() {
    let library = library(&[("types.sig", TYPES)]);
    let read = Signatures::new(&library);
    let part = Namespace::Prelude { label: "types" };
    let definition = |name| {
        let id = EntryId {
            part,
            name,
            overload: 0,
        };
        read.definition(id).unwrap().unwrap()
    };
    let yarn = definition("Yarn");
    let DefinitionNode::Type(d) = yarn.node() else {
        panic!("{yarn:?}");
    };
    let fields: Vec<_> = d
        .body()
        .unwrap()
        .members()
        .map(|m| at(TYPES, yarn.manifest_range(m.syntax().text_range())))
        .collect();
    assert_eq!(fields, ["colour: str", "length: int"]);
    let pattern = definition("Pattern");
    let DefinitionNode::Type(d) = pattern.node() else {
        panic!("{pattern:?}");
    };
    let aliased = d.aliased().unwrap().syntax_element().text_range();
    assert_eq!(
        at(TYPES, pattern.manifest_range(aliased)),
        "str(re\"[a-z|]+\")"
    );
    let snapped = definition("Snapped");
    let DefinitionNode::Error(d) = snapped.node() else {
        panic!("{snapped:?}");
    };
    assert_eq!(d.status().unwrap().text(), "409");
}

#[test]
fn nothing_is_said_about_an_opaque_type() {
    let library = library(&[("types.sig", TYPES)]);
    let read = Signatures::new(&library);
    let opaque: Vec<&Type<'_>> = library.modules()[0]
        .types()
        .filter(|t| t.implementation().is_some())
        .collect();
    assert_eq!(opaque.len(), 2);
    for t in opaque {
        let part = Namespace::Prelude { label: "types" };
        let id = EntryId {
            part,
            name: t.name(),
            overload: 0,
        };
        assert!(read.definition(id).is_none(), "{}", t.name());
    }
}

#[test]
fn two_choices_in_one_signature_keep_their_own_members() {
    let text = part("fn f(a: str, x: bytes | str = \"|\", n: int, y: html | Reel | json) -> str");
    read(&text, |f| {
        let members = |i: usize| -> Vec<_> {
            let param: &SignatureParam<'_> = &f.params()[i];
            for member in &param.members {
                let element = member.ty.syntax_element();
                assert_eq!(f.manifest_range(element.text_range()), member.range);
                assert_eq!(written(&member.ty), at(&text, member.range));
            }
            let ranges = param.members.iter().map(|m| at(&text, m.range));
            ranges.collect()
        };
        assert_eq!(members(1), ["bytes", "str"]);
        assert_eq!(members(3), ["html", "Reel", "json"]);
        assert!(members(0).is_empty() && members(2).is_empty());
        // The signature's own tree has the first member of each.
        for i in [1, 3] {
            let param = &f.params()[i];
            let ty = param.node.as_ref().unwrap().ty();
            assert_eq!(ty.as_ref(), Some(&param.members[0].ty));
        }
    });
}

#[test]
fn a_choice_without_a_default_ends_the_node_at_its_first_member() {
    let text = part("fn f(y: str, x: html | str) -> str");
    read(&text, |f| {
        let x = &f.params()[1];
        assert_eq!(at(&text, x.range), "x: html | str");
        let node = x.node.as_ref().unwrap().syntax().text_range();
        assert_eq!(at(&text, f.manifest_range(node)), "x: html");
        // A member of one word is a token.
        let ryo_syntax::ast::Type::Builtin(word) = &f.params()[1].members[1].ty else {
            panic!("{:?}", f.params()[1]);
        };
        assert_eq!(word.text(), "str");
    });
}

/// Each parameter of the entry `f` of `text` that has a node: its type, or the
/// members of its choice, and its default. The nodes must lie where the
/// parameter's own ranges are.
#[track_caller]
fn types_and_defaults(text: &str) -> Vec<(Vec<&str>, Option<&str>)> {
    let mut found = Vec::new();
    read(text, |f| {
        let place = |of: SyntaxElement| at(text, f.manifest_range(of.text_range()));
        for p in f.params() {
            let Some(node) = &p.node else { continue };
            let mut types = vec![place(node.ty().unwrap().syntax_element())];
            if let Some(first) = p.members.first() {
                assert_eq!(types, [at(text, first.range)]);
                types.clear();
            }
            for member in &p.members {
                types.push(at(text, member.range));
                assert_eq!(place(member.ty.syntax_element()), at(text, member.range));
                assert_eq!(written(&member.ty), at(text, member.range));
            }
            let default = node.default().map(|d| place(d.syntax_element()));
            found.push((types, default));
        }
    });
    found
}

#[test]
fn signs_inside_a_type_divide_nothing() {
    let read = |params: &str, expected: &[(&[&str], Option<&str>)]| {
        let text = part(&format!("fn f({params}) -> str"));
        let found = types_and_defaults(&text);
        let found: Vec<_> = found.iter().map(|(t, d)| (&t[..], *d)).collect();
        assert_eq!(found, expected, "{params}");
    };
    // `=` and `|` in the default of a field.
    read(
        "a: { b: str = \"c | d\", e: int = 1 }, n: int = 2",
        &[
            (&["{ b: str = \"c | d\", e: int = 1 }"], None),
            (&["int"], Some("2")),
        ],
    );
    read(
        "a: { b: bool = c || d } = e, n: bool = 1 is 1 | 2",
        &[
            (&["{ b: bool = c || d }"], Some("e")),
            (&["bool"], Some("1 is 1 | 2")),
        ],
    );
    read(
        "y: str, a: map<str, { b: str = \"c | d\", e: bool = g || h }> | str = \"i\"",
        &[
            (&["str"], None),
            (
                &["map<str, { b: str = \"c | d\", e: bool = g || h }>", "str"],
                Some("\"i\""),
            ),
        ],
    );
    // `->` in an argument, and `..<` in a refinement.
    read(
        "y: str, a: stream<(int) -> str> | bytes(1..<9) | str(..<9)",
        &[
            (&["str"], None),
            (&["stream<(int) -> str>", "bytes(1..<9)", "str(..<9)"], None),
        ],
    );
    // `|`, `//` and `"` in a pattern.
    read(
        "y: str, a: str(re\"b|c\") | bytes | json = \"b\"",
        &[
            (&["str"], None),
            (&["str(re\"b|c\")", "bytes", "json"], Some("\"b\"")),
        ],
    );
    read(
        "y: str, a: bytes | str(re\"b//c|d\\\"|e\") = \"g\", n: int",
        &[
            (&["str"], None),
            (&["bytes", "str(re\"b//c|d\\\"|e\")"], Some("\"g\"")),
            (&["int"], None),
        ],
    );
}

#[test]
fn lines_that_end_with_a_return_are_read_the_same() {
    let text = part("fn f<T: data>(x: T, y: bytes | str = \"🪡|\", t: type<T>, z: int = 1) -> [T]")
        .replace('\n', "\r\n");
    assert_eq!(
        types_and_defaults(&text),
        [
            (vec!["T"], None),
            (vec!["bytes", "str"], Some("\"🪡|\"")),
            (vec!["int"], Some("1"))
        ]
    );
    let text = part("fn f() -> bool").replace('\n', "\r\n");
    read(&text, |f| {
        let result = f.manifest_range(f.result().syntax_element().text_range());
        assert_eq!(at(&text, result), "bool");
        let whole = f.manifest_range(f.declaration().syntax().text_range());
        assert_eq!(at(&text, whole), "() -> bool");
    });

    // A definition too, and one with a comment after it.
    for line in ["type Thread = str(..9)", "type Thread = str // é 🪡"] {
        let text = format!("prelude t\r\n\r\n{line}\r\n");
        let library = library(&[("t.sig", &text)]);
        let read = Signatures::new(&library);
        let thread = read.definition(id("Thread")).unwrap().unwrap();
        let DefinitionNode::Type(d) = thread.node() else {
            panic!("{thread:?}");
        };
        let whole = at(&text, thread.manifest_range(d.syntax().text_range()));
        assert_eq!(whole, line.split(" //").next().unwrap());
    }
}

#[test]
fn an_error_may_have_no_fields() {
    for line in ["error Torn -> 404", "error Torn() -> 404"] {
        let text = format!("prelude t\n\n{line}\n");
        let library = library(&[("t.sig", &text)]);
        let read = Signatures::new(&library);
        let torn = read.definition(id("Torn")).unwrap().unwrap();
        let DefinitionNode::Error(d) = torn.node() else {
            panic!("{torn:?}");
        };
        assert_eq!(
            at(&text, torn.manifest_range(d.syntax().text_range())),
            line
        );
        assert_eq!(d.status().unwrap().text(), "404");
    }
}

#[test]
fn a_fault_in_one_entry_leaves_the_others_as_they_are() {
    let text = format!(
        "{}\nfn g<>(x: strr) -> str\n{}\ntype Frayed = strr\n",
        part("fn f(x: str) -> str"),
        super::support::native("t_g")
    );
    let library = library(&[("t.sig", &text)]);
    let read = Signatures::new(&library);
    assert!(read.signature(id("g")).unwrap().is_err());
    assert!(read.definition(id("Frayed")).unwrap().is_err());
    let f = read.signature(id("f")).unwrap().unwrap();
    assert_eq!(at(&text, f.params()[0].range), "x: str");
    // Each fault is kept as the trees are, and given again.
    let again = |name| read.signature(id(name)).unwrap().unwrap_err();
    assert!(std::ptr::eq(again("g"), again("g")));
}
