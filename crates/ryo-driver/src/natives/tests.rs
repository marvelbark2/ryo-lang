//! Each native entry of the library is bound, or a list says that it is not
//! yet: `expected-unbound.txt`, beside the slice that will have its native.
//! Slices and lists stand below `src/` of a crate, and are looked for there.
//!
//! Only symbols are compared, those of functions with functions and those of
//! types with types. That a record fits its entry in all else, such as the
//! class of a type or the arity of a function, is for T-VM-03 to test here.

use super::{functions, types};
use ryo_rt::abi::{NativeFn, OpaqueType};
use ryo_sig::{Entry, Implementation, std_library};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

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

/// The files of the two fixed lists.
const FIXED: [&str; 2] = [
    "crates/ryo-std/src/bind/mod.rs",
    "crates/ryo-driver/src/natives/mod.rs",
];

/// Where a bound symbol stands.
const FUNCTION: &str = "the functions of a slice";
const TYPE: &str = "the types of a slice";

/// The files of the slices in the fixed lists `name`, as the source has them.
/// The lists themselves cannot tell one empty slice from another.
fn fixed(root: &Path, name: &str) -> Vec<String> {
    let mut slices = Vec::new();
    for file in FIXED {
        let text = fs::read_to_string(root.join(file)).expect("a fixed list in UTF-8");
        let list = text
            .split_once(&format!("static {name}: "))
            .and_then(|(_, list)| list.split_once("];"))
            .unwrap_or_else(|| panic!("{file}: no list `{name}`"))
            .0;
        let own = file.split_once("/src/").expect("a file of a crate").0;
        for word in list.split(|c: char| c == ',' || c.is_whitespace()) {
            let Some(module) = word.strip_suffix(name).and_then(|w| w.strip_suffix("::")) else {
                continue;
            };
            let (krate, module) = module.split_once("::").unwrap_or(("crate", module));
            let krate = match krate {
                "crate" => own.to_owned(),
                other => format!("crates/{}", other.replace('_', "-")),
            };
            slices.push(format!("{krate}/src/{}.rs", module.replace("::", "/")));
        }
    }
    slices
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

#[test]
fn every_native_entry_is_bound_or_listed_once() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut wrong = Vec::new();

    // The files: one list beside each slice, and all of them known here.
    let mut files = BTreeSet::new();
    for krate in fs::read_dir(root.join("crates")).expect("the crates") {
        let src = krate.expect("a crate").path().join("src");
        if src.is_dir() {
            find(&root, &src, &mut files);
        }
    }
    let (slices, lists): (BTreeSet<_>, BTreeSet<_>) = files
        .iter()
        .map(String::as_str)
        .partition(|path| path.ends_with(".rs"));
    let known: BTreeSet<&str> = LISTS.iter().copied().collect();
    for path in lists.difference(&known) {
        wrong.push(format!("{path}: not in LISTS"));
    }
    for path in &known {
        if !lists.contains(path) {
            wrong.push(format!("{path}: in LISTS, and there is no such file"));
        }
        let slice = path.replace("expected-unbound.txt", "natives.rs");
        if !slices.contains(slice.as_str()) {
            wrong.push(format!("{path}: no `natives.rs` beside it"));
        }
    }
    for path in slices.iter().filter(|path| **path != COMPLETE) {
        let list = path.replace("natives.rs", "expected-unbound.txt");
        if !lists.contains(list.as_str()) {
            wrong.push(format!("{path}: no `expected-unbound.txt` beside it"));
        }
    }

    // The fixed lists: each slice once among the functions and the types.
    for (name, count) in [
        ("FUNCTIONS", functions().count()),
        ("TYPES", types().count()),
    ] {
        let fixed = fixed(&root, name);
        if fixed.len() != count {
            wrong.push(format!(
                "`{name}`: {count} slices, and the source names {}",
                fixed.len()
            ));
        }
        for path in &slices {
            let times = fixed.iter().filter(|slice| slice == path).count();
            if times != 1 {
                wrong.push(format!("{path}: {times} times in the lists `{name}`"));
            }
        }
        for path in &fixed {
            if !slices.contains(path.as_str()) {
                wrong.push(format!("{path}: in a list `{name}`, and no such file"));
            }
        }
    }

    // Where each symbol stands: in a slice, or in a list.
    let mut places: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let functions = functions().flatten().map(NativeFn::symbol);
    let types = types().flatten().map(OpaqueType::symbol);
    let bound = functions
        .map(|symbol| (symbol, FUNCTION))
        .chain(types.map(|symbol| (symbol, TYPE)));
    for (symbol, place) in bound {
        places.entry(symbol.to_owned()).or_default().push(place);
    }
    for path in lists.intersection(&known) {
        let text = fs::read_to_string(root.join(path)).expect("a list in UTF-8");
        let lines: Vec<&str> = text.split_terminator('\n').collect();
        if !lines.is_empty() && !text.ends_with('\n') {
            wrong.push(format!("{path}: no line feed at the end"));
        }
        for pair in lines.windows(2).filter(|pair| pair[0] >= pair[1]) {
            wrong.push(format!(
                "{path}: {:?} does not belong behind {:?}",
                pair[1], pair[0]
            ));
        }
        for line in lines {
            places.entry(line.to_owned()).or_default().push(path);
        }
    }

    // Each entry in one place, and nothing in a place that is no entry.
    let library = std_library().expect("the library can be read");
    for (id, entry) in library.entries() {
        let Some(Implementation::Native { symbol }) = entry.implementation() else {
            continue;
        };
        let (kind, other) = match entry {
            Entry::Function(_) => ("function", TYPE),
            Entry::Type(_) => ("type", FUNCTION),
        };
        match places.remove(symbol).as_deref() {
            Some(&[place]) if place == other => {
                wrong.push(format!("{symbol:?} is a {kind}, and stands in {place}"));
            }
            Some([_]) => {}
            Some(more) => wrong.push(format!("{symbol:?} stands in {}", more.join(" and in "))),
            None => wrong.push(format!(
                "{symbol:?} ({}) is not bound: list it beside the slice that will have it",
                id.name
            )),
        }
    }
    for (symbol, places) in places {
        let places = places.join(" and in ");
        wrong.push(format!(
            "{symbol:?} is no native entry, and stands in {places}"
        ));
    }

    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}
