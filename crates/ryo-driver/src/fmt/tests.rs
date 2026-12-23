//! The formatter over files, and what is left of a file if one cannot be
//! written.

use super::replace::replace;
use super::*;
use crate::check::MemoryLayer;
use std::fs;
use std::path::PathBuf;

const TOML: &str = "[package]\nname = \"harbour\"\nedition = \"1\"\nkind = \"lib\"\n";

fn laid_out(files: &[(&str, &str)]) -> Layouts {
    let toml = ("ryo.toml", TOML);
    let package: MemoryLayer = [toml].into_iter().chain(files.iter().copied()).collect();
    layouts(&package).expect("the package can be read")
}

fn of<'a>(all: &'a Layouts, path: &str) -> &'a Layout {
    let found = all.files.iter().find(|one| one.path == path);
    &found
        .unwrap_or_else(|| panic!("no {path} in {all:?}"))
        .layout
}

#[test]
fn a_file_is_as_it_is_or_gets_the_canonical_layout() {
    let all = laid_out(&[
        ("a.ryo", "fn a() -> int { 1 }\n"),
        ("sub/b.ryo", "fn b()->int{1}"),
    ]);
    assert!(all.refused.is_empty());
    assert_eq!(of(&all, "a.ryo"), &Layout::AsItIs);
    let Layout::Rewritten { old, new } = of(&all, "sub/b.ryo") else {
        panic!("{all:?}");
    };
    assert_eq!(old, b"fn b()->int{1}");
    assert_eq!(new, b"fn b() -> int { 1 }\n");
}

#[test]
fn a_byte_order_mark_stays() {
    let all = laid_out(&[
        ("a.ryo", "\u{feff}fn a() -> int { 1 }\n"),
        ("b.ryo", "\u{feff}fn b()->int{1}"),
    ]);
    assert_eq!(of(&all, "a.ryo"), &Layout::AsItIs);
    let Layout::Rewritten { old, new } = of(&all, "b.ryo") else {
        panic!("{all:?}");
    };
    assert_eq!(old, "\u{feff}fn b()->int{1}".as_bytes());
    assert_eq!(new, "\u{feff}fn b() -> int { 1 }\n".as_bytes());
}

#[test]
fn a_file_with_an_error_is_refused_alone() {
    let all = laid_out(&[("a.ryo", "fn a( {}"), ("b.ryo", "fn b()->int{nowhere}")]);
    let Layout::Refused(errors) = of(&all, "a.ryo") else {
        panic!("{all:?}");
    };
    assert!(!errors.is_empty());
    // A name that is not known is nothing to the layout.
    assert!(matches!(of(&all, "b.ryo"), Layout::Rewritten { .. }));
}

#[test]
fn what_is_no_module_is_not_looked_at() {
    let toml = format!("{TOML}\n[assets]\ndir = \"pictures\"\n");
    let package: MemoryLayer = [
        ("ryo.toml", toml.as_str()),
        ("a.ryo", "fn a() {}\n"),
        ("pictures/b.ryo", "fn b( {}"),
        ("migrations/c.ryo", "fn c( {}"),
        (".git/d.ryo", "fn d( {}"),
    ]
    .into_iter()
    .collect();
    let all = layouts(&package).unwrap();
    let paths: Vec<&str> = all.files.iter().map(|one| one.path.as_str()).collect();
    assert_eq!(paths, ["a.ryo"]);
}

#[test]
fn without_knowing_the_directory_of_assets_no_file_is_looked_at() {
    let a = ("a.ryo", "fn a( {}");
    let bad = format!("{TOML}\n[assets]\ndir = 3\n");
    for toml in [None, Some(("ryo.toml", bad.as_str()))] {
        let package: MemoryLayer = toml.into_iter().chain([a]).collect();
        let all = layouts(&package).unwrap();
        assert!(all.files.is_empty(), "{all:?}");
        assert!(!all.refused.is_empty(), "{toml:?}");
    }
    // Another mistake says nothing about where the modules are.
    let other = format!("{TOML}\n[nonsense]\n");
    let package: MemoryLayer = [("ryo.toml", other.as_str()), a].into_iter().collect();
    let all = layouts(&package).unwrap();
    assert_eq!((all.files.len(), all.refused.len()), (1, 0), "{all:?}");
}

/// A directory with the file `a.ryo`, and the path of the file.
fn directory(text: &[u8]) -> (tempfile::TempDir, PathBuf) {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let path = directory.path().join("a.ryo");
    fs::write(&path, text).expect("write a file");
    (directory, path)
}

/// The names in a directory.
fn names(directory: &Path) -> Vec<String> {
    let all = fs::read_dir(directory).expect("read the directory");
    all.map(|one| one.unwrap().file_name().into_string().unwrap())
        .collect()
}

#[test]
fn a_file_is_replaced_and_nothing_else_is_left() {
    let (directory, path) = directory(b"old");
    replace(&path, b"old", b"new").unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"new");
    assert_eq!(names(directory.path()), ["a.ryo"]);
}

#[test]
fn a_file_that_somebody_changed_stays_as_it_is() {
    let (directory, path) = directory(b"theirs");
    let error = replace(&path, b"old", b"new").unwrap_err();
    assert!(error.to_string().contains("in the meantime"), "{error}");
    assert_eq!(fs::read(&path).unwrap(), b"theirs");
    assert_eq!(names(directory.path()), ["a.ryo"]);
}

#[test]
fn a_file_that_has_gone_does_not_come_back() {
    let (directory, path) = directory(b"old");
    fs::remove_file(&path).unwrap();
    replace(&path, b"old", b"new").unwrap_err();
    assert_eq!(names(directory.path()), [""; 0]);
}

#[test]
fn what_is_left_of_an_earlier_process_is_in_nobodys_way() {
    let (directory, path) = directory(b"old");
    let left = format!(".ryo-fmt-{}-0", std::process::id());
    fs::write(directory.path().join(&left), "left").unwrap();
    replace(&path, b"old", b"new").unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"new");
    assert_eq!(fs::read(directory.path().join(&left)).unwrap(), b"left");
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn the_permissions_stay() {
        for wanted in [0o600, 0o640, 0o664, 0o755] {
            let (_directory, path) = directory(b"old");
            set_mode(&path, wanted);
            replace(&path, b"old", b"new").unwrap();
            assert_eq!(mode(&path), wanted, "{wanted:o}");
        }
    }

    #[test]
    fn a_file_that_nobody_may_write_stays_as_it_is() {
        let (directory, path) = directory(b"old");
        set_mode(&path, 0o444);
        if fs::OpenOptions::new().write(true).open(&path).is_ok() {
            // Whoever runs this may write everything.
            return;
        }
        let error = replace(&path, b"old", b"new").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(names(directory.path()), ["a.ryo"]);
    }

    #[test]
    fn a_link_is_not_replaced() {
        let (directory, target) = directory(b"old");
        let link = directory.path().join("b.ryo");
        symlink(&target, &link).unwrap();
        replace(&link, b"old", b"new").unwrap_err();
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    }
}
