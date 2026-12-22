//! The fixtures' library against the manifests in `std/sig`: what the
//! fixtures take an entry to be is what the library says that it is.
//!
//! The entries are compared as the fixtures' reader leaves them, so that a
//! word that it passes over is found as well as one that is wrong.

use super::super::*;
use super::pen::Pen;
use super::read::EntryPlace;
use super::{EntryFacts, LIBRARY};
use crate::ty::{EntryRef, LibraryPart, Param, ParamDefault, ParamForm, Ty};
use ryo_sig::{Definition, Effect, Kind, Mark, Namespace};
use std::collections::BTreeMap;

/// What can differ in an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum What {
    /// Its presence, or the number of its overloads.
    Entry,
    /// The names of its type parameters.
    TypeParams,
    /// Their bounds.
    Bounds,
    /// The names, forms and types of its parameters and their defaults.
    Params,
    Result,
    Errors,
    Effects,
    /// Whether it can wait by itself.
    Waits,
    /// Whether it is written in Ryo or native.
    Prelude,
    /// Where it can be called, and whether it is read like a field.
    Marks,
    /// The declaration of a type: its kind, or what is in it.
    Type,
}

/// What is said of an entry, part by part, as text.
type Said = BTreeMap<What, String>;
/// By the part of the library, the name and the place among the overloads.
type Entries = BTreeMap<(String, String, usize), Said>;

/// Every entry of the texts of some manifests.
fn of_manifests(files: &[(&str, String)]) -> Entries {
    let mut entries = Entries::new();
    let mut add = |part: &str, name: &str, said| {
        let key = |n| (part.to_owned(), name.to_owned(), n);
        let n = (0..).find(|&n| !entries.contains_key(&key(n))).unwrap();
        entries.insert(key(n), said);
    };
    for (file, text) in files {
        let module = ryo_sig::parse(file, text).expect("a manifest");
        let part = match module.namespace() {
            Namespace::Module { path } => format!("module {path}"),
            Namespace::Prelude { label } => format!("prelude {label}"),
        };
        for it in module.functions() {
            let signature = it.signature();
            let angle = signature.strip_prefix('<');
            let own = angle.map_or("", |rest| rest.split_once(">(").unwrap().0);
            let own = own
                .split(", ")
                .map(|one| one.split_once(": ").unwrap_or((one, "")));
            let params = it
                .params()
                .iter()
                .map(|param| &text[param.range.to_usize()]);
            let is_prelude = it.implementation() == ryo_sig::Implementation::Prelude;
            let marks = it.marks().iter().filter(|&mark| mark != Mark::Waits);
            let said = [
                (What::TypeParams, list(own.clone().map(|(name, _)| name))),
                (What::Bounds, list(own.map(|(_, bound)| bound))),
                (What::Params, list(params)),
                (What::Result, text[it.result_range().to_usize()].to_owned()),
                (What::Errors, list(it.errors().iter())),
                (What::Effects, list(it.effects().iter().map(Effect::name))),
                // The program has to assume it of a body that it may lack.
                (
                    What::Waits,
                    (is_prelude || it.marks().contains(Mark::Waits)).to_string(),
                ),
                (What::Prelude, is_prelude.to_string()),
                (What::Marks, list(marks.map(|mark| format!("{mark:?}")))),
            ];
            add(&part, it.full_name(), said.into());
        }
        for it in module.types() {
            let kind = match it.definition() {
                Definition::Opaque(Kind::Handle) => " handle",
                Definition::Opaque(Kind::Data { encodable: true }) => " data",
                Definition::Opaque(Kind::Data { encodable: false }) => " data noencode",
                Definition::Opaque(Kind::Function) => " function",
                _ => "",
            };
            let said = format!("{}{kind}", it.declaration());
            add(&part, it.name(), [(What::Type, said)].into());
        }
    }
    entries
}

fn list<S: AsRef<str>>(items: impl Iterator<Item = S>) -> String {
    let items: Vec<String> = items.map(|item| item.as_ref().to_owned()).collect();
    items.join("; ")
}

/// Every entry that the fixtures declare, as their reader has read it.
fn of_fixtures() -> Entries {
    let pen = Pen::new(ProgramBuilder::new(), LIBRARY, &[]);
    let mut entries = Entries::new();
    let builder = pen.p.borrow();
    let types = builder.types();
    let part_of = |part| match part {
        LibraryPart::Module(path) => format!("module {}", types.text(path)),
        LibraryPart::Prelude(label) => format!("prelude {}", types.text(label)),
    };
    for facts in &pen.facts {
        let EntryFacts {
            entry,
            errors,
            effects,
            can_wait,
        } = facts;
        let LibraryEntry {
            signature,
            implementation,
        } = &pen.known[entry];
        // A type parameter is shown with its owner.
        let owner = format!("{}.", types.show_entry(*entry));
        let show = |ty: Ty| types.show(ty).to_string().replace(&owner, "");
        let params = signature.params.iter().enumerate();
        let params = params.map(|(n, param)| {
            shown(param, &default_of(&pen, *entry, n), &show, |n| {
                types.text(signature.type_params[n].name.symbol).to_owned()
            })
        });
        let own = signature.type_params.iter();
        let marks = [
            (pen.members.borrow().contains(entry), Mark::Member),
            (pen.places_of[entry] == EntryPlace::Let, Mark::Toplevel),
            (pen.places_of[entry] == EntryPlace::Test, Mark::Test),
        ];
        let marks = marks.iter().filter(|(has, _)| *has);
        // A set has the order of the ids, a manifest that of the names.
        let names = errors.errors().iter().map(|&def| types.path(def));
        let names: std::collections::BTreeSet<&str> = names.collect();
        let said = [
            (
                What::TypeParams,
                list(own.clone().map(|own| types.text(own.name.symbol))),
            ),
            (
                What::Bounds,
                list(own.map(|own| own.bound.map_or("", crate::ty::Bound::name))),
            ),
            (What::Params, list(params)),
            (What::Result, show(signature.result.ty().unwrap())),
            (
                What::Errors,
                list(names.into_iter().chain(errors.any().then_some("any"))),
            ),
            (What::Effects, list(effects.iter().map(Effect::name))),
            (What::Waits, can_wait.to_string()),
            (
                What::Prelude,
                (*implementation != Implementation::Native).to_string(),
            ),
            (
                What::Marks,
                list(marks.map(|(_, mark)| format!("{mark:?}"))),
            ),
        ];
        let key = (
            part_of(entry.part),
            types.text(entry.name).to_owned(),
            entry.overload as usize,
        );
        entries.insert(key, said.into());
    }
    // What stands in the library and is no entry is written in Ryo.
    for item in pen
        .items
        .iter()
        .filter(|item| !LIBRARY[..item.start].ends_with("pub "))
    {
        let def = builder.program().def(item.def);
        let Parent::Library(part) = def.parent else {
            unreachable!("nothing else is read")
        };
        let text = &LIBRARY[item.start..item.end];
        let said = match text.strip_prefix("opaque ") {
            // The fields are the compiler's, and no manifest has them.
            Some(rest) => format!("type {}", rest.split(" {").next().unwrap()),
            None => text.to_owned(),
        };
        let key = (part_of(part), types.path(item.def).to_owned(), 0);
        entries.insert(key, [(What::Type, said)].into());
    }
    entries
}

/// The text of the default of a parameter.
fn default_of(pen: &Pen, entry: EntryRef, n: usize) -> String {
    let n = u32::try_from(n).unwrap();
    let places = pen.places.borrow();
    let own = BodyOwner::EntryDefault { entry, param: n };
    let place = places.iter().find(|(_, place)| place.owner == own);
    place.map_or_else(String::new, |(_, place)| {
        LIBRARY[place.start..place.end].trim().to_owned()
    })
}

/// A parameter as a manifest writes it.
fn shown(
    param: &Param,
    default: &str,
    show: &dyn Fn(Ty) -> String,
    own: impl Fn(usize) -> String,
) -> String {
    let (var, ty) = match &param.form {
        ParamForm::Value(ty) => ("", show(*ty)),
        ParamForm::Updated(ty) => ("var ", show(*ty)),
        ParamForm::Choice(members) => {
            let members: Vec<String> = members.iter().map(|&ty| show(ty)).collect();
            ("", members.join(" | "))
        }
        ParamForm::Type(n) => ("", format!("type<{}>", own(*n as usize))),
        ParamForm::Job => ("", "job".into()),
        ParamForm::JobRest => return "...job".into(),
        ParamForm::ContextRest => return "...context".into(),
    };
    assert_eq!(default.is_empty(), param.default == ParamDefault::None);
    let name = &LIBRARY[param.name.span.range.to_usize()];
    let default = if default.is_empty() {
        String::new()
    } else {
        format!(" = {default}")
    };
    format!("{var}{name}: {ty}{default}")
}

/// What the fixtures say otherwise than the manifests.
fn differences(fixtures: &Entries, manifests: &Entries) -> Vec<(String, What)> {
    let mut found = Vec::new();
    for ((part, name, n), said) in fixtures {
        let of = |n| manifests.get(&(part.clone(), name.clone(), n));
        let Some(right) = of(*n) else {
            found.push((name.clone(), What::Entry));
            continue;
        };
        // A name that is overloaded has all its overloads.
        let next = (part.clone(), name.clone(), n + 1);
        if of(n + 1).is_some() && !fixtures.contains_key(&next) {
            found.push((name.clone(), What::Entry));
        }
        for what in said.keys().chain(right.keys()) {
            let it = (name.clone(), *what);
            if said.get(what) != right.get(what) && !found.contains(&it) {
                found.push(it);
            }
        }
    }
    found
}

/// The manifests, each text a copy.
fn manifests() -> Vec<(&'static str, String)> {
    let files = ryo_sig::std_files().iter();
    files
        .map(|file| (file.path, file.text.to_owned()))
        .collect()
}

#[test]
fn the_entries_are_those_of_the_library() {
    let (fixtures, manifests) = (of_fixtures(), of_manifests(&manifests()));
    assert!(fixtures.len() > 140, "{}", fixtures.len());
    let wrong = differences(&fixtures, &manifests);
    let both = wrong.iter().map(|(name, what)| {
        let of = |entries: &Entries| {
            let own = entries.iter().filter(|((_, own, _), _)| own == name);
            own.map(|(_, said)| said.get(what).cloned())
                .collect::<Vec<_>>()
        };
        format!(
            "{name} {what:?}: {:?} is {:?}",
            of(&fixtures),
            of(&manifests)
        )
    });
    assert!(wrong.is_empty(), "{}", both.collect::<Vec<_>>().join("\n"));
}

/// A difference of each kind, written into a copy of the manifests, is found
/// and is the only one.
#[test]
fn an_entry_that_differs_is_found() {
    let (fixtures, right) = (of_fixtures(), manifests());
    for (part, old, new, name, what) in [
        (
            "module std.cors",
            "methods: [str] =",
            "verbs: [str] =",
            "allow",
            What::Params,
        ),
        (
            "module std.cors",
            "credentials: bool",
            "credentials: bool?",
            "allow",
            What::Params,
        ),
        ("module std.cors", "= 10m", "= 11m", "allow", What::Params),
        ("module std.cors", " = 10m", "", "allow", What::Params),
        (
            "prelude coll",
            "push<T>(var xs",
            "push<T>(xs",
            "push",
            What::Params,
        ),
        (
            "prelude topics",
            "broadcast<T: encodable>(t: type<T>)",
            "broadcast<T: encodable>(t: T)",
            "broadcast",
            What::Params,
        ),
        (
            "prelude jobs_app",
            "delay: duration, ...job",
            "...job",
            "enqueue_in",
            What::Params,
        ),
        (
            "prelude context",
            "(...context, body",
            "(body",
            "with_context",
            What::Params,
        ),
        (
            "module std.mail",
            "body: html | str, cc",
            "body: str, cc",
            "queue",
            What::Params,
        ),
        (
            "prelude web_limits",
            "key: (() -> str)?",
            "key: () -> str?",
            "rate",
            What::Params,
        ),
        (
            "prelude text",
            "fn trim(s",
            "fn trim<T>(s",
            "trim",
            What::TypeParams,
        ),
        (
            "prelude coll",
            "map<T, U>(",
            "map<U, T>(",
            "map",
            What::TypeParams,
        ),
        (
            "prelude json",
            "decode<T: data>",
            "decode<T: encodable>",
            "decode",
            What::Bounds,
        ),
        (
            "prelude streams",
            "send<T>(",
            "send<T: data>(",
            "send",
            What::Bounds,
        ),
        (
            "prelude time",
            "now() -> time",
            "now() -> date",
            "now",
            What::Result,
        ),
        (
            "prelude json",
            "key: str) -> json?",
            "key: str) -> json",
            "get",
            What::Result,
        ),
        (
            "prelude time",
            "errors Invalid",
            "errors none",
            "today",
            What::Errors,
        ),
        (
            "prelude sh",
            "errors NotFound, Timeout",
            "errors Timeout",
            "run",
            What::Errors,
        ),
        (
            "prelude time",
            "effects time",
            "effects none",
            "now",
            What::Effects,
        ),
        (
            "prelude files",
            "effects fs.write",
            "effects fs.read, fs.write",
            "save",
            What::Effects,
        ),
        (
            "prelude tx",
            "    marks waits\n",
            "",
            "transaction",
            What::Waits,
        ),
        (
            "prelude text",
            "native std_text_trim\n",
            "marks waits\n    native std_text_trim\n",
            "trim",
            What::Waits,
        ),
        (
            "module std.mail",
            "errors none\n    prelude",
            "errors none\n    marks waits\n    native std_mail_queue",
            "queue",
            What::Prelude,
        ),
        (
            "prelude test_response",
            "marks member test",
            "marks test",
            "status",
            What::Marks,
        ),
        (
            "prelude turns_app",
            "    marks toplevel\n",
            "",
            "atom",
            What::Marks,
        ),
        (
            "prelude middleware_types",
            "kind handle",
            "kind data",
            "Rate",
            What::Type,
        ),
        (
            "prelude types",
            "{ asc, desc }",
            "{ desc, asc }",
            "Sort",
            What::Type,
        ),
        (
            "prelude types",
            "retry_after: duration? = null) -> 503",
            "retry_after: duration? = null) -> 500",
            "Unavailable",
            What::Type,
        ),
        (
            "prelude text",
            "fn lower(",
            "fn small(",
            "lower",
            What::Entry,
        ),
        (
            "prelude text",
            "fn lower(",
            "fn is_empty(b: bytes) -> bool\n    effects none\n    errors none\n    native std_text_is_empty_too\n\nfn lower(",
            "is_empty",
            What::Entry,
        ),
    ] {
        let mut files = right.clone();
        let header = format!("{part}\n");
        let own = files.iter_mut().find(|(_, text)| text.starts_with(&header));
        let (_, text) = own.unwrap_or_else(|| panic!("no file is {part}"));
        // Behind the name of the entry, or where the change itself has it.
        let from = text
            .find(&format!("fn {name}"))
            .filter(|_| !old.contains(name));
        let at = from.unwrap_or(0) + text[from.unwrap_or(0)..].find(old).expect(old);
        text.replace_range(at..at + old.len(), new);
        let found = differences(&fixtures, &of_manifests(&files));
        assert_eq!(found, [(name.to_owned(), what)], "{old:?} is {new:?}");
    }
}
