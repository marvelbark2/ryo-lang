//! The one test over the library as it is built: every entry of every manifest
//! is what it says, and a program finds it. Whoever adds a manifest keeps it
//! green.

#![forbid(unsafe_code)]

#[path = "decl_support.rs"]
mod support;

use ryo_base::Symbol;
use ryo_sema::hir::{DefKind, Parent};
use ryo_sema::names::{Builtin, Item, Lookup};
use ryo_sema::ty::{Contents, DeclKind, DefId, EntryRef, Kind, LibraryPart};
use ryo_sig::{Definition, Namespace};
use support::{Solved, World};

/// A program that names nothing, over the library: whatever a file of it
/// finds, it finds at the last level.
fn solved() -> Solved {
    World::new(&[("main.ryo", "fn f() { }\n")])
        .over_std()
        .solve()
}

fn symbol(solved: &mut Solved, name: &str) -> Symbol {
    solved.program.name(name)
}

/// What a file of the program finds under a path.
fn find(solved: &mut Solved, path: &str) -> Option<Item> {
    let file = solved.sources.find("main.ryo").expect("it is loaded");
    let mut parts = path.split('.');
    let name = symbol(solved, parts.next().expect("a path has a name"));
    let mut found = solved.names.lookup(file, name);
    for part in parts {
        let Lookup::Found(of) = found else {
            return None;
        };
        let name = symbol(solved, part);
        found = solved.names.member(file, of, name)?;
    }
    match found {
        Lookup::Found(item) => Some(item),
        _ => None,
    }
}

/// Whether an item is the functions of the library with a name in a part of
/// it, or a word of the language that they share.
fn has_function(solved: &Solved, item: Item, path: &str, name: &str) -> bool {
    let set = match item {
        Item::LibraryFunctions(set) => set,
        Item::BuiltinOrFunctions(word, set) => {
            assert_eq!(word.text(), name, "the word is the name");
            assert_eq!(Builtin::from_text(name), Some(word));
            set
        }
        _ => return false,
    };
    let types = solved.types();
    let is_it = |entry: &EntryRef| {
        let part = match entry.part {
            LibraryPart::Module(part) | LibraryPart::Prelude(part) => types.text(part),
        };
        types.text(entry.name) == name && part == path
    };
    solved.names.entries_in(set).iter().any(is_it)
}

#[test]
fn every_entry_of_the_library() {
    let library = ryo_sig::std_library().expect("the manifests are right");
    let files = ryo_sig::std_files();
    assert!(files.iter().any(|file| file.path.starts_with("app/")));
    assert_eq!(
        library.modules().len(),
        files.len(),
        "each file has its part"
    );
    let mut solved = solved();
    assert_eq!(solved.all_reports(), [""; 0]);

    let defs: Vec<(DefId, Parent)> = {
        let defs = solved.program.program().defs().iter();
        defs.map(|(id, def)| (id, def.parent)).collect()
    };
    let mut of_library = defs
        .iter()
        .filter(|(_, parent)| matches!(parent, Parent::Library(_)));
    let (mut types, mut functions) = (0, 0);
    for module in library.modules() {
        let (path, is_module) = match module.namespace() {
            Namespace::Module { path } => (path, true),
            Namespace::Prelude { label } => (label, false),
        };
        for it in module.types() {
            types += 1;
            let name = it.name();
            let at = format!("{}: {name}", module.file());
            let &(def, _) = of_library.next().expect("it has a definition");
            assert_eq!(
                solved.types().text(solved.types().decl_name(def)),
                name,
                "{at}"
            );
            declared(&solved, def, it.definition(), &at);
            assert!(!solved.answers.is_incomplete(def), "{at}");
            assert_eq!(find(&mut solved, name), Some(Item::Def(def)), "{at}");
            let qualified = format!("std.{name}");
            assert_eq!(find(&mut solved, &qualified), Some(Item::Def(def)), "{at}");
        }
        for it in module.functions() {
            functions += 1;
            if it.owner().is_some() {
                continue;
            }
            let name = it.name();
            let at = format!("{}: {name}", module.file());
            let full = if is_module {
                format!("{path}.{name}")
            } else {
                name.to_owned()
            };
            let item = find(&mut solved, &full).unwrap_or_else(|| panic!("{at} is not found"));
            assert!(has_function(&solved, item, path, name), "{at}: {item:?}");
        }
    }
    assert!(of_library.next().is_none(), "a definition for each entry");
    assert!(types > 0 && functions > 0);
}

/// Checks that a definition is what its entry says.
fn declared(solved: &Solved, def: DefId, entry: Definition, at: &str) {
    let types = solved.types();
    let kind = types.decl_kind(def).expect("it is declared");
    let contents = types.contents(def).expect("it has contents");
    let header = &solved.program.program().def(def).kind;
    let is_right = match entry {
        Definition::Alias => {
            kind == DeclKind::Alias
                && matches!(contents, Contents::Alias(_))
                && matches!(header, DefKind::Type(_))
        }
        Definition::Record => {
            kind == DeclKind::Record
                && matches!(contents, Contents::Record(_))
                && matches!(header, DefKind::Type(_))
        }
        Definition::Enum => {
            kind == DeclKind::Enum
                && matches!(contents, Contents::Enum(_))
                && matches!(header, DefKind::Enum(_))
        }
        Definition::Error => {
            kind == DeclKind::Error
                && matches!(contents, Contents::Error(_))
                && matches!(header, DefKind::Error(_))
        }
        Definition::Opaque(of) => {
            let Contents::Opaque(own) = contents else {
                panic!("{at}: {contents:?}");
            };
            let wanted = match of {
                ryo_sig::Kind::Data { encodable } => (Kind::Data, encodable),
                ryo_sig::Kind::Handle => (Kind::Handle, false),
                ryo_sig::Kind::Function => (Kind::Function, false),
            };
            assert_eq!((own.kind, own.encodable), wanted, "{at}");
            kind == DeclKind::Opaque && matches!(header, DefKind::Opaque(_))
        }
    };
    assert!(is_right, "{at}: {kind:?} {contents:?}");
}

#[test]
fn the_fields_of_any_error_and_of_a_fault() {
    let solved = solved();
    assert!(
        solved
            .contents("Error")
            .ends_with("{ status: int, name: str, message: str }")
    );
    assert!(
        solved
            .contents("Fault")
            .ends_with("{ name: str, message: str }")
    );
}

#[test]
fn a_part_of_the_library_that_is_not_there() {
    for text in [
        "use std.nope\n",
        "type A { a: std.Nope }\n",
        "fn f() -> int { std.nope.f() }\n",
        "fn f() -> int { std.nope }\n",
    ] {
        let solved = World::new(&[("main.ryo", text)]).over_std().solve();
        let said = solved.all_reports();
        assert_eq!(said.len(), 1, "{text}: {said:?}");
        assert!(said[0].contains("`std`"), "{text}: {said:?}");
    }
}
