//! The cases of `conformance/29-tools/fmt` against `ryo fmt` as a whole
//! (§29.2): each holds the files of a program, and the same files as they are
//! to be laid out.
//!
//! The suite command only asks whether such a program is accepted. Here the
//! files are written to a directory, `ryo fmt` runs there twice, and the
//! bytes are compared; and the program that is laid out has to be accepted as
//! well. The formatter alone is tested against the same cases by `ryo-syntax`.

use ryo_driver::check::{DiskLayer, check};
use ryo_driver::command::{Console, Exit};
use ryo_driver::fmt;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const TOML: &str = "[package]\nname = \"case\"\nedition = \"1\"\n\n\
     [app]\norigin = \"env:ORIGIN\"\nsecret = \"env:SECRET\"\n\n\
     [database]\nurl = \"env:DATABASE_URL\"\n";

/// The files below a directory, by their paths from there.
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    let mut open = vec![root.to_path_buf()];
    while let Some(directory) = open.pop() {
        let entries = fs::read_dir(&directory).unwrap_or_else(|e| panic!("{directory:?}: {e}"));
        for path in entries.map(|one| one.expect("an entry").path()) {
            if path.is_dir() {
                open.push(path);
            } else {
                let name = path.strip_prefix(root).expect("it is below the root");
                found.insert(name.to_path_buf(), fs::read(&path).expect("read a file"));
            }
        }
    }
    found
}

/// Runs `ryo fmt` in a directory: how it ended, and what it wrote.
fn run(root: &Path) -> (Exit, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut console = Console {
        out: &mut out,
        err: &mut err,
        color: false,
    };
    let exit = fmt::run(root, &mut console).expect("writing to memory does not fail");
    let text = |bytes| String::from_utf8(bytes).expect("UTF-8");
    (exit, text(out), text(err))
}

#[test]
fn every_case_gets_the_layout_that_it_asks_for() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/29-tools/fmt");
    let mut cases: Vec<PathBuf> = files(&root)
        .into_keys()
        .filter(|path| path.ends_with("case.toml"))
        .map(|path| root.join(path.parent().expect("a file has a parent")))
        .filter(|case| case.join("layout").is_dir())
        .collect();
    cases.sort();
    assert!(!cases.is_empty(), "no case has a layout");
    let mut wrong = Vec::new();
    for case in &cases {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let at = directory.path();
        let before = files(&case.join("package"));
        for (path, bytes) in &before {
            let path = at.join(path);
            fs::create_dir_all(path.parent().unwrap()).expect("create a directory");
            fs::write(path, bytes).expect("write a file");
        }
        if !at.join("ryo.toml").exists() {
            fs::write(at.join("ryo.toml"), TOML).expect("write a file");
        }
        let first = run(at);
        let mut after = files(at);
        let mut wanted = before;
        wanted.extend(files(&case.join("layout")));
        if !wanted.contains_key(Path::new("ryo.toml")) {
            after.remove(Path::new("ryo.toml"));
        }
        let name = case.strip_prefix(&root).unwrap().display();
        if first.0 != Exit::Good || after != wanted {
            wrong.push(format!("{name}: {:?}\n{}", first.0, first.2));
        }
        let second = run(at);
        if second.0 != Exit::Good || !second.1.is_empty() {
            wrong.push(format!("{name}, the second time: {second:?}"));
        }
        let checked = check(&DiskLayer::new(at)).expect("the files can be read");
        if checked.has_errors() {
            wrong.push(format!("{name}, laid out: {:?}", checked.diagnostics));
        }
    }
    let count = cases.len();
    assert!(
        wrong.is_empty(),
        "{} of {count}:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}
