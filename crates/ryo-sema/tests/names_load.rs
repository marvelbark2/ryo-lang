//! Loading a package: which directories are modules, in which order files are
//! read, and what the three layers of files give.

#![forbid(unsafe_code)]

use ryo_base::SourceDb;
use ryo_sema::package::{
    DiskLayer, FileLayer, LoadError, MemoryLayer, OverlayLayer, PackageFiles, load,
};
use std::path::PathBuf;
use std::{fs, io};

fn memory(paths: &[&str]) -> MemoryLayer {
    paths.iter().map(|path| (*path, *path)).collect()
}

/// Every directory with the names of its files, `*` before a step.
fn shown(files: &PackageFiles) -> Vec<String> {
    let one = |at: usize| {
        let directory = &files.directories()[at];
        let names: Vec<&str> = directory.files.iter().map(|f| &*f.name).collect();
        let mark = if directory.is_module() { "" } else { "*" };
        format!("{mark}{}: {}", directory.path, names.join(" "))
    };
    (0..files.directories().len()).map(one).collect()
}

fn loaded(layer: &dyn FileLayer, without: &[&str]) -> (PackageFiles, SourceDb) {
    let without: Vec<String> = without.iter().map(|one| (*one).to_owned()).collect();
    let mut sources = SourceDb::new();
    let files = load(layer, &without, "", &mut sources).expect("it can be read");
    (files, sources)
}

#[test]
fn modules_are_the_directories_with_sources_and_the_root() {
    let layer = memory(&[
        "z.ryo",
        "a.ryo",
        "ryo.toml",
        "README.md",
        "billing/tax/rates.ryo",
        "billing/tax/notes.txt",
        "shop/cart.ryo",
        "docs/plan.txt",
    ]);
    let (files, _) = loaded(&layer, &[]);
    assert_eq!(
        shown(&files),
        [
            ": a.ryo z.ryo",
            "*billing: ",
            "billing.tax: rates.ryo",
            "shop: cart.ryo",
        ]
    );
    let parents: Vec<Option<usize>> = files.directories().iter().map(|d| d.parent).collect();
    assert_eq!(parents, [None, Some(0), Some(1), Some(0)]);
    let names: Vec<&str> = files.directories().iter().map(|d| d.name()).collect();
    assert_eq!(names, ["", "billing", "tax", "shop"]);
}

#[test]
fn a_source_file_has_a_name_before_its_ending() {
    let layer = memory(&[".ryo", "a/.ryo", "b/.x.ryo", "b/ryo", "b/y.ryo.old"]);
    assert_eq!(shown(&loaded(&layer, &[]).0), [": ", "b: .x.ryo"]);
}

#[test]
fn the_root_is_a_module_without_files() {
    let (files, sources) = loaded(&memory(&[]), &[]);
    assert_eq!(shown(&files), [": "]);
    assert!(files.directories()[0].is_module());
    assert!(sources.is_empty());
}

#[test]
fn a_package_inside_a_package_is_a_directory_like_any_other() {
    let layer = memory(&["main.ryo", "tool/ryo.toml", "tool/main.ryo"]);
    assert_eq!(
        shown(&loaded(&layer, &[]).0),
        [": main.ryo", "tool: main.ryo"]
    );
}

#[test]
fn what_begins_with_a_dot_or_is_listed_has_no_modules() {
    let layer = memory(&[
        "main.ryo",
        ".git/hooks/a.ryo",
        "a/.cache/b/c.ryo",
        "a/d.ryo",
        "assets/x/y.ryo",
        "web/assets/z.ryo",
        "migrations/m.ryo",
        "assets2/k.ryo",
    ]);
    let (files, _) = loaded(&layer, &["assets/", "./migrations", "web//assets", "", "."]);
    assert_eq!(shown(&files), [": main.ryo", "a: d.ryo", "assets2: k.ryo"]);
}

#[test]
fn order_is_that_of_paths_and_then_of_names() {
    // By code points `B` stands before `_`, and that before `a`; a file of
    // the root stands before every directory.
    let layer = memory(&[
        "zz.ryo",
        "a_b/x.ryo",
        "a/b/x.ryo",
        "a/x.ryo",
        "a/B.ryo",
        "a/_.ryo",
        "B/x.ryo",
        "a1/x.ryo",
        "\u{e9}/x.ryo",
    ]);
    let (files, sources) = loaded(&layer, &[]);
    assert_eq!(
        shown(&files),
        [
            ": zz.ryo",
            "B: x.ryo",
            "a: B.ryo _.ryo x.ryo",
            "a.b: x.ryo",
            "a1: x.ryo",
            "a_b: x.ryo",
            "\u{e9}: x.ryo",
        ]
    );
    let names: Vec<&str> = sources.iter().map(|file| file.name()).collect();
    assert_eq!(names[0], "zz.ryo");
    assert_eq!(names[2..5], ["a/B.ryo", "a/_.ryo", "a/x.ryo"]);
}

#[test]
fn a_dot_in_a_name_does_not_make_two_modules_one() {
    let layer = memory(&["a/b/x.ryo", "a.b/x.ryo", "a.b/c/x.ryo", "a/b.c/x.ryo"]);
    let (files, _) = loaded(&layer, &[]);
    let paths: Vec<&str> = files.directories().iter().map(|d| &*d.path).collect();
    assert!(paths.is_sorted() && paths.windows(2).all(|two| two[0] != two[1]));
    assert_eq!(files.directories().len(), 6);
    for directory in &files.directories()[1..] {
        let parent = &files.directories()[directory.parent.expect("below the root")];
        let above = directory.directory.rsplit_once('/').map_or("", |two| two.0);
        assert_eq!(&*parent.directory, above);
    }
}

#[test]
fn sources_have_the_prefix_and_keep_their_diagnostics() {
    let mut layer = MemoryLayer::new();
    layer.insert("good.ryo", "let a = 1\n");
    layer.insert("bad.ryo", b"let b = \xff\n".to_vec());
    layer.insert("cut.ryo", "let =\n");
    let mut sources = SourceDb::new();
    let files = load(&layer, &[], "deps/shop/", &mut sources).expect("it can be read");
    let root = &files.directories()[0];
    let codes = |at: usize| -> Vec<&str> {
        let found = root.files[at].diagnostics.iter();
        found.map(|one| &one.code().id()[..3]).collect()
    };
    assert_eq!(codes(0)[0], "SRC");
    assert_eq!(codes(1)[0], "PAR");
    assert!(codes(2).is_empty());
    for (file, name) in root.files.iter().zip(["bad.ryo", "cut.ryo", "good.ryo"]) {
        assert_eq!(&*file.name, name);
        assert_eq!(sources.file(file.file).name(), format!("deps/shop/{name}"));
        // The tree holds the whole text.
        assert_eq!(file.tree.text(), sources.file(file.file).text());
    }
}

#[test]
fn an_edited_file_is_read_again_alone() {
    let layer: MemoryLayer = [("a.ryo", "let a = 1\n"), ("b.ryo", "let b = 1\n")]
        .into_iter()
        .collect();
    let (mut files, mut sources) = loaded(&layer, &[]);
    let id = files.directories()[0].files[0].file;
    sources.set_text(id, "let =\n").expect("a small text");
    assert!(files.read_again(id, &sources));
    let [a, b] = &files.directories()[0].files[..] else {
        panic!("two files")
    };
    assert_eq!(a.tree.text(), "let =\n");
    assert!(!a.diagnostics.is_empty());
    assert_eq!(b.tree.text(), "let b = 1\n");
    let mut other = SourceDb::new();
    other.add("x", "").expect("one file");
    other.add("y", "").expect("two files");
    let foreign = other.add("z", "").expect("three files");
    assert!(!files.read_again(foreign, &other));
}

/// A layer that lists a file and cannot read it.
struct Locked;

impl FileLayer for Locked {
    fn list(&self, _: &mut dyn FnMut(&str) -> bool) -> io::Result<Vec<String>> {
        Ok(vec!["a/secret.ryo".to_owned()])
    }

    fn read(&self, _: &str) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

#[test]
fn what_cannot_be_read_is_an_error_of_the_caller() {
    let error = load(&Locked, &[], "", &mut SourceDb::new()).expect_err("it is locked");
    assert!(error.to_string().contains("a/secret.ryo"), "{error}");
    let LoadError::Read { path, error } = error else {
        panic!("{error:?}")
    };
    assert_eq!(path, "a/secret.ryo");
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);

    let gone = DiskLayer::new("no/such/directory/here");
    let error = load(&gone, &[], "", &mut SourceDb::new()).expect_err("it is not there");
    assert!(matches!(error, LoadError::List(_)), "{error:?}");

    // Two packages cannot have one prefix.
    let layer = memory(&["a.ryo"]);
    let mut sources = SourceDb::new();
    load(&layer, &[], "", &mut sources).expect("the first");
    let error = load(&layer, &[], "", &mut sources).expect_err("the second");
    assert!(matches!(error, LoadError::Source(_)), "{error:?}");
}

/// A directory of its own for one test, removed at the end.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the target directory can be written");
        Scratch(root)
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().expect("a parent")).expect("a directory");
        fs::write(path, text).expect("a file");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_disk_gives_what_memory_gives() {
    let paths = [
        "main.ryo",
        "ryo.toml",
        "a/b/c.ryo",
        "a/B.ryo",
        ".git/x.ryo",
        "assets/y.ryo",
    ];
    let scratch = Scratch::new("names_load_disk");
    for path in paths {
        scratch.write(path, path);
    }
    let disk = DiskLayer::new(&scratch.0);
    assert_eq!(
        shown(&loaded(&disk, &["assets"]).0),
        shown(&loaded(&memory(&paths), &["assets"]).0)
    );
    let all = |layer: &dyn FileLayer| {
        let mut listed = layer.list(&mut |_| true).expect("it can be listed");
        listed.sort();
        listed
    };
    assert_eq!(all(&disk), all(&memory(&paths)));
    assert_eq!(disk.read("a/b/c.ryo").expect("it is there"), b"a/b/c.ryo");
    // A directory that is refused is not looked into, nor are those below it.
    let mut asked = Vec::new();
    let mut enter = |directory: &str| {
        asked.push(directory.to_owned());
        directory != "a"
    };
    let mut listed = disk.list(&mut enter).expect("it can be listed");
    listed.sort();
    asked.sort();
    assert_eq!(asked, [".git", "a", "assets"]);
    assert_eq!(
        listed,
        [".git/x.ryo", "assets/y.ryo", "main.ryo", "ryo.toml"]
    );
}

#[cfg(unix)]
#[test]
fn links_are_not_followed() {
    use std::os::unix::fs::symlink;
    let scratch = Scratch::new("names_load_links");
    scratch.write("main.ryo", "");
    scratch.write("real/a.ryo", "");
    symlink(scratch.0.join("real"), scratch.0.join("linked")).expect("a link");
    symlink(scratch.0.join("main.ryo"), scratch.0.join("copy.ryo")).expect("a link");
    symlink(&scratch.0, scratch.0.join("real/around")).expect("a link");
    let (files, _) = loaded(&DiskLayer::new(&scratch.0), &[]);
    assert_eq!(shown(&files), [": main.ryo", "real: a.ryo"]);
}

#[test]
fn open_buffers_lie_over_the_files_below() {
    let below: MemoryLayer = [("a.ryo", "let a = 1\n"), ("b.ryo", "let b = 1\n")]
        .into_iter()
        .collect();
    let over: MemoryLayer = [("b.ryo", "let b = 2\n"), ("new/c.ryo", "let c = 3\n")]
        .into_iter()
        .collect();
    let layer = OverlayLayer::new(over, below);
    let (files, sources) = loaded(&layer, &[]);
    assert_eq!(shown(&files), [": a.ryo b.ryo", "new: c.ryo"]);
    let texts: Vec<&str> = sources.iter().map(|file| file.text()).collect();
    assert_eq!(texts, ["let a = 1\n", "let b = 2\n", "let c = 3\n"]);

    // An error of the layer above is not hidden by the one below.
    let locked = OverlayLayer::new(Locked, memory(&["a/secret.ryo"]));
    assert!(load(&locked, &[], "", &mut SourceDb::new()).is_err());
}
