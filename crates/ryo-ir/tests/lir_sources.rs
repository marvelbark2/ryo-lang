//! The sources beside the examples are programs of the language, as far as a
//! parser can tell.

use ryo_base::SourceDb;
use ryo_ir::lir::examples;
use ryo_ir::lir::ty::Kind;
use ryo_syntax::parse::decl::parse;

#[test]
fn the_sources_parse() {
    for e in examples::all() {
        let mut files = SourceDb::new();
        let name = format!("{}.ryo", e.name);
        let file = files.add(name, e.source.to_owned()).unwrap();
        let parsed = parse(e.source, file);
        assert!(
            parsed.diagnostics.is_empty(),
            "{}: {:#?}",
            e.name,
            parsed.diagnostics
        );
    }
}

/// The message of an error that declares none comes from its name (§5.7(2)).
#[test]
fn an_error_has_the_message_of_its_name() {
    let mut seen = 0;
    for e in examples::all() {
        for (_, t) in e.image.types().iter() {
            let Kind::Error {
                fields,
                default_message,
                ..
            } = &t.kind
            else {
                continue;
            };
            assert!(fields.iter().all(|f| &*f.name != "message"));
            let mut words = String::new();
            for c in t.name.chars() {
                if c.is_uppercase() && !words.is_empty() {
                    words.push(' ');
                }
                words.extend(c.to_lowercase());
            }
            assert_eq!(**default_message, *words, "{}", e.name);
            seen += 1;
        }
    }
    assert_eq!(seen, 5);
}
