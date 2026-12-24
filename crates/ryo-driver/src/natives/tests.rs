//! The table as it is, against the library and the lists of what is not bound
//! yet: `expected-unbound.txt`, beside the slice that will have the native.
//! Slices and lists stand below `src/` of a crate, and are looked for there.
//!
//! - Each slice is in the fixed lists, once ([`files_wrong`]).
//! - Each native entry is in one slice or in one list, and nothing else is
//!   ([`places_wrong`]).
//! - Each record that is bound fits its entry: the parameters and the result of
//!   a function, the class of a type ([`records_wrong`]), and whether it waits
//!   ([`waits_wrong`]).
//!
//! Each of these gets the table as an argument, so that the tests of `made` can
//! give it one that is wrong, in every way there is, and read what it says.

use super::{check, functions, records, types};
use ryo_rt::abi::{NativeFn, OpaqueType};
use ryo_rt::desc::OpaqueClass;
use ryo_sig::{Definition, Entry, Implementation, Kind, Library, Mark, Module, std_library};
use ryo_vm::native::Record;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

mod made;

/// The lists, by their paths in the workspace. Each names the symbols of
/// functions and of types, one a line, in the order of their bytes, and
/// nothing else.
const LISTS: &[&str] = &[
    "crates/ryo-std/src/coll/expected-unbound.txt",
    "crates/ryo-std/src/crypto/expected-unbound.txt",
    "crates/ryo-std/src/identity/expected-unbound.txt",
    "crates/ryo-std/src/num/expected-unbound.txt",
    "crates/ryo-std/src/text/expected-unbound.txt",
    "crates/ryo-std/src/time/expected-unbound.txt",
    "crates/ryo-rt/src/stream/expected-unbound.txt",
    "crates/ryo-codec/src/json/expected-unbound.txt",
    "crates/ryo-codec/src/multipart/expected-unbound.txt",
    "crates/ryo-data/src/held/expected-unbound.txt",
    "crates/ryo-data/src/notify/expected-unbound.txt",
    "crates/ryo-data/src/once/expected-unbound.txt",
    "crates/ryo-data/src/sqllit/expected-unbound.txt",
    "crates/ryo-data/src/sudo/expected-unbound.txt",
    "crates/ryo-data/src/tx/expected-unbound.txt",
    "crates/ryo-jobs/src/event/expected-unbound.txt",
    "crates/ryo-jobs/src/run/expected-unbound.txt",
    "crates/ryo-jobs/src/schedule/expected-unbound.txt",
    "crates/ryo-out/src/client/expected-unbound.txt",
    "crates/ryo-out/src/fs/expected-unbound.txt",
    "crates/ryo-out/src/http/expected-unbound.txt",
    "crates/ryo-out/src/sh/expected-unbound.txt",
    "crates/ryo-out/src/storage/expected-unbound.txt",
    "crates/ryo-web/src/context/expected-unbound.txt",
    "crates/ryo-web/src/deferred/expected-unbound.txt",
    "crates/ryo-web/src/forms/expected-unbound.txt",
    "crates/ryo-web/src/markup/expected-unbound.txt",
    "crates/ryo-web/src/middleware/expected-unbound.txt",
    "crates/ryo-web/src/response/expected-unbound.txt",
    "crates/ryo-web/src/session/expected-unbound.txt",
    "crates/ryo-web/src/socket/expected-unbound.txt",
    "crates/ryo-web/src/stream/expected-unbound.txt",
    "crates/ryo-driver/src/assets/expected-unbound.txt",
    "crates/ryo-driver/src/config/expected-unbound.txt",
    "crates/ryo-driver/src/mail/expected-unbound.txt",
    "crates/ryo-driver/src/observe/expected-unbound.txt",
    "crates/ryo-driver/src/test/expected-unbound.txt",
    "crates/ryo-driver/src/test/doubles/expected-unbound.txt",
    "crates/ryo-driver/src/test/request/expected-unbound.txt",
];

/// The one slice without a list, because it lacks nothing.
const COMPLETE: &str = "crates/ryo-rt/src/atom/natives.rs";

/// The files of the two fixed lists, in the order in which [`functions`] and
/// [`types`] join them.
const FIXED: [&str; 2] = [
    "crates/ryo-std/src/bind/mod.rs",
    "crates/ryo-driver/src/natives/mod.rs",
];

/// The table of natives, each slice with its file, and the lists.
#[derive(Clone, Default)]
struct Table<'t> {
    functions: Vec<(&'t str, &'static [NativeFn])>,
    types: Vec<(&'t str, &'static [OpaqueType])>,
    /// The path and the text of each list.
    lists: Vec<(&'t str, &'t str)>,
}

/// What the workspace has of slices and lists.
#[derive(Clone, Default)]
struct Files {
    /// Each `natives.rs` and each `expected-unbound.txt` below `src/` of a
    /// crate.
    found: BTreeSet<String>,
    /// The files of the slices in the fixed lists of functions.
    functions: Vec<String>,
    /// Those in the fixed lists of types.
    types: Vec<String>,
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

impl Files {
    fn read(root: &Path) -> Files {
        let mut found = BTreeSet::new();
        for krate in fs::read_dir(root.join("crates")).expect("the crates") {
            let src = krate.expect("a crate").path().join("src");
            if src.is_dir() {
                find(root, &src, &mut found);
            }
        }
        let fixed = |name| {
            let slices = FIXED.iter().map(|file| {
                let text = fs::read_to_string(root.join(file)).expect("a fixed list in UTF-8");
                fixed(file, &text, name)
            });
            slices.collect::<Vec<_>>().concat()
        };
        Files {
            functions: fixed("FUNCTIONS"),
            types: fixed("TYPES"),
            found,
        }
    }
}

/// Adds the paths, from `root`, of the slices and the lists below `dir`.
fn find(root: &Path, dir: &Path, found: &mut BTreeSet<String>) {
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.expect("an entry of a directory").path();
        if path.is_dir() {
            find(root, &path, found);
        } else if path.ends_with("natives.rs") || path.ends_with("expected-unbound.txt") {
            let path = path.strip_prefix(root).expect("a path below the root");
            found.insert(path.to_str().expect("a path in UTF-8").to_owned());
        }
    }
}

/// The files of the slices in the fixed list `name` of `file`, whose text is
/// `text`. The list itself cannot tell one empty slice from another.
fn fixed(file: &str, text: &str, name: &str) -> Vec<String> {
    // Without comments: a note can quote the list, or name a slice.
    let code = text.lines().map(|l| l.split("//").next().unwrap_or(l));
    let code = code.collect::<Vec<_>>().join("\n");
    let list = code
        .split_once(&format!("static {name}: "))
        .and_then(|(_, list)| list.split_once("];"))
        .unwrap_or_else(|| panic!("{file}: no list `static {name}: … ];`"))
        .0;
    let own = file.split_once("/src/").expect("a file of a crate").0;
    let words = list.split(|c: char| c == ',' || c.is_whitespace());
    let modules = words.filter_map(|w| w.strip_suffix(name)?.strip_suffix("::"));
    let paths = modules.map(|module| {
        let (krate, module) = module.split_once("::").unwrap_or(("crate", module));
        let krate = match krate {
            "crate" => own.to_owned(),
            other => format!("crates/{}", other.replace('_', "-")),
        };
        format!("{krate}/src/{}.rs", module.replace("::", "/"))
    });
    paths.collect()
}

/// What is wrong with the files: a slice without its list or a list without its
/// slice, a list that `known` does not have, a slice that is not in the fixed
/// lists or is there twice. `counts` are the slices of functions and those of
/// types that the fixed lists have when they are compiled.
fn files_wrong(files: &Files, known: &[&str], counts: [usize; 2]) -> Vec<String> {
    let mut wrong = Vec::new();
    let (slices, lists): (BTreeSet<&str>, BTreeSet<&str>) = files
        .found
        .iter()
        .map(String::as_str)
        .partition(|path| path.ends_with(".rs"));
    for path in lists.iter().filter(|path| !known.contains(path)) {
        wrong.push(format!(
            "{path} is a list that this test does not know: add its path to `LISTS`, in \
             crates/ryo-driver/src/natives/tests.rs"
        ));
    }
    for path in known {
        if !lists.contains(path) {
            wrong.push(format!(
                "{path} is in `LISTS` of this test, and there is no such file: a list stays when \
                 it is empty, so put it back"
            ));
        }
        let slice = path.replace("expected-unbound.txt", "natives.rs");
        if !slices.contains(slice.as_str()) {
            wrong.push(format!(
                "{path} has no `natives.rs` beside it, for the natives that it lists"
            ));
        }
    }
    for path in slices.iter().filter(|path| **path != COMPLETE) {
        let list = path.replace("natives.rs", "expected-unbound.txt");
        if !lists.contains(list.as_str()) {
            wrong.push(format!(
                "{path} has no `expected-unbound.txt` beside it, for the natives that it still \
                 lacks: add one, empty if there are none"
            ));
        }
    }
    for (name, fixed, count) in [
        ("FUNCTIONS", &files.functions, counts[0]),
        ("TYPES", &files.types, counts[1]),
    ] {
        let of = format!("`static {name}` of {} and {}", FIXED[0], FIXED[1]);
        if fixed.len() != count {
            wrong.push(format!(
                "{of}: together they have {count} slices, and their text names {}: write each \
                 slice by its full path, one a line",
                fixed.len()
            ));
        }
        for path in &slices {
            match fixed.iter().filter(|slice| slice == path).count() {
                0 => wrong.push(format!(
                    "{path} is in neither `static {name}`, so nobody finds its natives: add it to \
                     {}, or to {} if it is of ryo-std",
                    FIXED[1], FIXED[0]
                )),
                1 => {}
                times => wrong.push(format!(
                    "{path} is {times} times in {of}: leave it there once"
                )),
            }
        }
        for path in fixed {
            if !slices.contains(path.as_str()) {
                wrong.push(format!("{path} is in {of}, and there is no such file"));
            }
        }
    }
    wrong
}

/// Where a symbol stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place<'t> {
    /// Bound, among the `FUNCTIONS` of this file.
    Function(&'t str),
    /// Bound, among the `TYPES` of this file.
    Type(&'t str),
    /// In this list, so not bound yet.
    List(&'t str),
}

/// The native entries of `library`, by their symbols.
fn entries<'l>(
    library: &'l Library<'_>,
) -> impl Iterator<Item = (&'l str, &'l Module<'l>, &'l Entry<'l>)> {
    let entries = library.modules().iter();
    entries
        .flat_map(|module| module.entries().iter().map(move |entry| (module, entry)))
        .filter_map(|(module, entry)| match entry.implementation()? {
            Implementation::Native { symbol } => Some((symbol, module, entry)),
            Implementation::Prelude | Implementation::Builtin => None,
        })
}

/// The file and the line of an entry, and the line itself.
fn at(module: &Module<'_>, entry: &Entry<'_>) -> String {
    let (line, _) = module.line_column(entry.range().start());
    let file = module.file();
    format!("std/sig/{file}:{line}, `{}`", entry.declaration())
}

/// What is wrong with the places of the symbols: an entry that is neither bound
/// nor listed, or is so twice; a symbol that is no entry; an unordered list.
fn places_wrong(library: &Library<'_>, table: &Table<'_>) -> Vec<String> {
    let mut wrong = Vec::new();
    let mut places: BTreeMap<&str, Vec<Place<'_>>> = BTreeMap::new();
    for (file, slice) in &table.functions {
        for native in *slice {
            let place = Place::Function(file);
            places.entry(native.symbol()).or_default().push(place);
        }
    }
    for (file, slice) in &table.types {
        for native in *slice {
            let place = Place::Type(file);
            places.entry(native.symbol()).or_default().push(place);
        }
    }
    for (path, text) in &table.lists {
        if !text.is_empty() && !text.ends_with('\n') {
            wrong.push(format!("{path}: the last line has no line feed at its end"));
        }
        let lines: Vec<&str> = text.split_terminator('\n').collect();
        for pair in lines.windows(2).filter(|pair| pair[0] >= pair[1]) {
            wrong.push(format!(
                "{path}: {:?} does not belong behind {:?}: the lines stand in the order of their \
                 bytes, each once",
                pair[1], pair[0]
            ));
        }
        for line in lines {
            places.entry(line).or_default().push(Place::List(path));
        }
    }

    for (symbol, module, entry) in entries(library) {
        let at = at(module, entry);
        let (kind, name) = match entry {
            Entry::Function(_) => ("function", "FUNCTIONS"),
            Entry::Type(_) => ("type", "TYPES"),
        };
        let places = places.remove(symbol).unwrap_or_default();
        for place in &places {
            let (file, other) = match (place, entry) {
                (Place::Function(file), Entry::Type(_)) => (file, "FUNCTIONS"),
                (Place::Type(file), Entry::Function(_)) => (file, "TYPES"),
                _ => continue,
            };
            wrong.push(format!(
                "`{symbol}` is a {kind} ({at}), and stands in the `{other}` of {file}: its record \
                 belongs into the `{name}` there"
            ));
        }
        let bound: Vec<&str> = (places.iter())
            .filter_map(|place| match place {
                Place::Function(file) | Place::Type(file) => Some(*file),
                Place::List(_) => None,
            })
            .collect();
        let listed: Vec<&str> = (places.iter())
            .filter_map(|place| match place {
                Place::List(path) => Some(*path),
                Place::Function(_) | Place::Type(_) => None,
            })
            .collect();
        if bound.len() > 1 {
            wrong.push(format!(
                "`{symbol}` is bound {} times, in {}: one record is enough, delete the others",
                bound.len(),
                bound.join(" and in ")
            ));
        }
        if let Some(file) = bound.first() {
            for path in &listed {
                wrong.push(format!(
                    "`{symbol}` is bound, in {file}, and {path} still lists it as not bound: \
                     delete its line there"
                ));
            }
        } else if listed.is_empty() {
            wrong.push(format!(
                "`{symbol}` ({at}) is not bound. Put its record in the `{name}` of the \
                 `natives.rs` of the module that implements it. As long as nobody has written it, \
                 its symbol is a line of the `expected-unbound.txt` beside that file"
            ));
        } else if listed.len() > 1 {
            wrong.push(format!(
                "`{symbol}` is in {} lists, {}: it belongs beside the one slice that will have it",
                listed.len(),
                listed.join(" and ")
            ));
        }
    }
    for (symbol, places) in places {
        for place in places {
            wrong.push(match place {
                Place::Function(file) | Place::Type(file) => format!(
                    "{symbol:?} is bound, in {file}, and no entry of std/sig says \
                     `native {symbol}`: write the symbol as the entry has it, or delete the record"
                ),
                Place::List(path) => format!(
                    "{path} lists {symbol:?}, and no entry of std/sig says `native {symbol}`: \
                     write the symbol as the entry has it, or delete the line"
                ),
            });
        }
    }
    wrong
}

/// What to do about a record that is not what its entry asks for.
const CORRECT: &str =
    "Correct the native; if it is the entry that is wrong, that is a change of std/sig";

/// The same for a handle whose record says `Function`: that can be right.
const OUTLASTS: &str = "`Function` is right if a value has to be in a constant or in a `let` of a \
                        module, where no handle can be. What is missing then is the line of the \
                        symbol in `LASTING`, which the integrator adds, with the reason; the \
                        record stays as it is. If no value has to be there, the class is `Handle`";

/// What is wrong with the records of `table` that have an entry in `library`.
fn records_wrong(library: &Library<'_>, table: &Table<'_>) -> Vec<String> {
    let entries: HashMap<&str, (&Module<'_>, &Entry<'_>)> = entries(library)
        .map(|(symbol, module, entry)| (symbol, (module, entry)))
        .collect();
    let mut wrong = Vec::new();
    let mut refused = |symbol: &str, file: &str, module, entry, error: String, advice: &str| {
        let at = at(module, entry);
        wrong.push(format!(
            "`{symbol}`, bound in {file}, is not what its entry asks for ({at}): {error}. {advice}"
        ));
    };
    for (file, slice) in &table.functions {
        for native in *slice {
            let Some((module, entry @ Entry::Function(function))) = entries.get(native.symbol())
            else {
                continue;
            };
            if let Err(error) = check::function(module.text(), function, native) {
                refused(native.symbol(), file, module, entry, error, CORRECT);
            }
        }
    }
    for (file, slice) in &table.types {
        for native in *slice {
            let Some((module, entry @ Entry::Type(ty))) = entries.get(native.symbol()) else {
                continue;
            };
            if let Err(error) = check::opaque(ty, native) {
                let advice = match (ty.definition(), native.class()) {
                    (Definition::Opaque(Kind::Handle), OpaqueClass::Function) => OUTLASTS,
                    _ => CORRECT,
                };
                refused(native.symbol(), file, module, entry, error, advice);
            }
        }
    }
    wrong
}

/// The lines of `values`, which is the list `name` of [`check`], that name no
/// handle of `library`: a line with a mistake in it would say nothing, and
/// nobody would know.
fn values_wrong(library: &Library<'_>, name: &str, values: &[&str]) -> Vec<String> {
    let handles: BTreeSet<&str> = entries(library)
        .filter_map(|(symbol, _, entry)| match entry {
            Entry::Type(ty) => {
                (ty.definition() == Definition::Opaque(Kind::Handle)).then_some(symbol)
            }
            Entry::Function(_) => None,
        })
        .collect();
    let stale = values.iter().filter(|line| !handles.contains(**line));
    stale
        .map(|line| {
            format!(
                "`{name}` of crates/ryo-driver/src/natives/check.rs names {line:?}, and no type \
                 of std/sig has `kind handle` and `native {line}`: delete the line, or correct it"
            )
        })
        .collect()
}

/// The handles that a function of `library` with the mark `toplevel` gives and
/// that `lasting`, which is [`check::LASTING`], does not name. Such a value
/// stands in a `let` of a module, and is refused there if its type has the class
/// of a handle.
fn lasting_missing(library: &Library<'_>, lasting: &[&str]) -> Vec<String> {
    let types = || library.modules().iter().flat_map(Module::types);
    let mut wrong = Vec::new();
    for (_, module, entry) in entries(library) {
        let Entry::Function(function) = entry else {
            continue;
        };
        if !function.marks().contains(Mark::Toplevel) {
            continue;
        }
        let range = function.result_range();
        let result = &module.text()[range.start() as usize..range.end() as usize];
        let name = result
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .next();
        for ty in types().filter(|ty| Some(ty.name()) == name) {
            let Some(Implementation::Native { symbol }) = ty.implementation() else {
                continue;
            };
            if ty.definition() == Definition::Opaque(Kind::Handle) && !lasting.contains(&symbol) {
                wrong.push(format!(
                    "`{symbol}` is `kind handle`, and a function with the mark `toplevel` gives \
                     one ({}): it stands in a `let` of a module, where no handle can be. So its \
                     record needs the class `Function`, and its symbol a line in `LASTING` of \
                     crates/ryo-driver/src/natives/check.rs",
                    at(module, entry)
                ));
            }
        }
    }
    wrong
}

/// Whether each record says of waiting what the lines of its entry say, read
/// here as they stand in the file.
fn waits_wrong(library: &Library<'_>, records: &[Record]) -> Vec<String> {
    let marked: HashMap<&str, bool> = entries(library)
        .map(|(symbol, module, entry)| {
            let range = entry.range();
            let lines = &module.text()[range.start() as usize..range.end() as usize];
            let marks = lines
                .lines()
                .find_map(|l| l.trim_start().strip_prefix("marks "));
            let waits = marks.is_some_and(|m| m.split(' ').any(|mark| mark == "waits"));
            (symbol, waits)
        })
        .collect();
    let mut wrong = Vec::new();
    for record in records {
        let symbol = record.symbol();
        let words = |waits| if waits { "waits" } else { "does not wait" };
        match marked.get(symbol) {
            Some(waits) if *waits == record.waits() => {}
            Some(waits) => wrong.push(format!(
                "`{symbol}` {} by the table and {} by its entry: `records`, in {}, has to take \
                 the mark `waits` from the entry",
                words(record.waits()),
                words(*waits),
                FIXED[1]
            )),
            None => wrong.push(format!("`{symbol}` has a record and no entry")),
        }
    }
    wrong
}

/// Fails with all that is wrong, one a line.
#[track_caller]
fn nothing(wrong: Vec<String>) {
    assert!(
        wrong.is_empty(),
        "\n\nThe notes of {} say how a native is bound.\n\n- {}\n",
        FIXED[1],
        wrong.join("\n- ")
    );
}

/// The files of the workspace, its lists, and the library.
fn all() -> (
    Files,
    Vec<(&'static str, String)>,
    &'static Library<'static>,
) {
    let root = root();
    let files = Files::read(&root);
    let there = LISTS.iter().filter(|path| files.found.contains(**path));
    let lists = there.map(|path| {
        let text = fs::read_to_string(root.join(path));
        (*path, text.unwrap_or_else(|e| panic!("{path}: {e}")))
    });
    let lists = lists.collect();
    (
        files,
        lists,
        std_library().expect("the library can be read"),
    )
}

/// The table of this build. The fixed lists give the slices and, read as text,
/// their files, in the same order.
fn table<'t>(files: &'t Files, lists: &'t [(&'static str, String)]) -> Table<'t> {
    fn named<T>(files: &[String], slices: impl Iterator<Item = T>) -> Vec<(&str, T)> {
        files.iter().map(String::as_str).zip(slices).collect()
    }
    Table {
        functions: named(&files.functions, functions()),
        types: named(&files.types, types()),
        lists: lists.iter().map(|(p, text)| (*p, text.as_str())).collect(),
    }
}

#[test]
fn every_native_entry_is_bound_or_listed_once() {
    let (files, lists, library) = all();
    let counts = [functions().count(), types().count()];
    // Without the right files no slice has its name.
    nothing(files_wrong(&files, LISTS, counts));
    nothing(places_wrong(library, &table(&files, &lists)));
}

#[test]
fn every_record_fits_its_entry() {
    let (files, lists, library) = all();
    let mut wrong = records_wrong(library, &table(&files, &lists));
    wrong.extend(values_wrong(library, "LASTING", check::LASTING));
    wrong.extend(values_wrong(library, "VALUES", check::VALUES));
    wrong.extend(lasting_missing(library, check::LASTING));
    match records(library) {
        Ok(records) => {
            wrong.extend(waits_wrong(library, &records));
            let symbols = |of: &mut dyn Iterator<Item = &'static str>| of.collect::<Vec<_>>();
            assert_eq!(
                symbols(&mut records.iter().map(Record::symbol)),
                symbols(&mut functions().flatten().map(NativeFn::symbol)),
            );
        }
        Err(none) => wrong.push(none.to_string()),
    }
    nothing(wrong);
}

/// The natives that were there before this table, and the only ones that no
/// list may name.
#[test]
fn atoms_and_sleep_are_bound() {
    let (files, lists, library) = all();
    let table = table(&files, &lists);
    let symbols = |of: &str| {
        let part = library.modules().iter().find(|m| m.file() == of);
        let entries = part.expect("a file of the library").entries().iter();
        let native = entries.filter_map(|e| match e.implementation()? {
            Implementation::Native { symbol } => Some(symbol),
            Implementation::Prelude | Implementation::Builtin => None,
        });
        native.collect::<Vec<_>>()
    };
    let all = [symbols("core/turns.sig"), symbols("app/turns_app.sig")].concat();
    assert_eq!(
        all,
        [
            "std_turns_atom",
            "std_turns_sleep",
            "std_turns_app_atom",
            "std_turns_app_get",
            "std_turns_app_set",
            "std_turns_app_update",
        ],
        "core/turns.sig and app/turns_app.sig have other native entries now: name them here too, \
         and bind them in {COMPLETE}, which has no list of what it lacks"
    );
    for symbol in all {
        let mut functions = table.functions.iter().filter(|(file, _)| *file == COMPLETE);
        let mut types = table.types.iter().filter(|(file, _)| *file == COMPLETE);
        let bound = functions.any(|(_, slice)| slice.iter().any(|n| n.symbol() == symbol))
            || types.any(|(_, slice)| slice.iter().any(|n| n.symbol() == symbol));
        assert!(
            bound,
            "`{symbol}` is not bound in {COMPLETE}: put its record back there"
        );
        for (path, text) in &table.lists {
            let listed = text.lines().any(|line| line == symbol);
            assert!(!listed, "`{symbol}` is bound: delete its line in {path}");
        }
    }
    // As a handle, an atom could be in no `let` of a module (D-124(7)).
    let mut atoms = types().flatten().filter(|t| t.symbol() == "std_turns_atom");
    let class = atoms.next().map(OpaqueType::class);
    assert_eq!(class, Some(OpaqueClass::Function));
}

/// The two that turn the forms of `ryo_sig` into those of `ryo_rt` name each
/// of them (D-53). With an arm for all others a new form would compile, and be
/// taken for something that it is not.
#[test]
fn both_conversions_have_an_arm_for_each_form() {
    for file in [
        "crates/ryo-driver/src/natives/check.rs",
        "crates/ryo-std/tests/bind_structure.rs",
    ] {
        let text = fs::read_to_string(root().join(file)).expect("a source in UTF-8");
        let mut lines = text.lines();
        let head = lines.find(|l| l.ends_with("match param.form {"));
        let head =
            head.unwrap_or_else(|| panic!("{file}: no line ends with `match param.form {{`"));
        let indent = &head[..head.len() - head.trim_start().len()];
        let end = format!("{indent}}}");
        let body = lines.take_while(|l| !l.starts_with(&end));
        let own = body.filter_map(|l| l.strip_prefix(indent)?.strip_prefix("    "));
        let arms = own.filter(|l| !l.starts_with([' ', '/']) && l.contains("=>"));
        let mut forms: Vec<&str> = arms.filter_map(|l| l.split(" =>").next()).collect();
        forms.sort_unstable();
        assert_eq!(
            forms,
            [
                "ryo_sig::ParamForm::ContextRest",
                "ryo_sig::ParamForm::Job",
                "ryo_sig::ParamForm::JobRest",
                "ryo_sig::ParamForm::Ordinary",
                "ryo_sig::ParamForm::TypeArgument",
                "ryo_sig::ParamForm::UpdatedReceiver",
            ],
            "{file}: one arm for each form, and none for all others"
        );
    }
}
