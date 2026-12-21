//! Black-box tests of the rules between manifest files (README §1, §4, §9),
//! and of the embedded manifest.

use ryo_std::manifest::{
    DuplicateKind, Library, ManifestErrorKind as K, Namespace, parse, std_files, std_library,
};

const HTTP: &str = include_str!("fixtures/sample/http.sig");
const IDENTITY: &str = include_str!("fixtures/sample/identity.sig");

fn library<'a>(
    files: &[(&'a str, &'a str)],
) -> Result<Library<'a>, ryo_std::manifest::ManifestError> {
    Library::parse(files.iter().copied())
}

/// The fault of a set of files: (kind, file, line, column).
fn fault(files: &[(&str, &str)]) -> (K, String, u32, u32) {
    match library(files) {
        Ok(_) => panic!("accepted {files:?}"),
        Err(e) => (e.kind().clone(), e.file().to_owned(), e.line(), e.column()),
    }
}

/// The duplicate's kind, name and first place (file, line, column).
fn duplicate(kind: K) -> (DuplicateKind, String, (String, u32, u32)) {
    let K::Duplicate { kind, name, first } = kind else {
        panic!("not a duplicate: {kind:?}")
    };
    (
        kind,
        name,
        (first.file.to_string(), first.line, first.column),
    )
}

fn ty(name: &str, symbol: &str) -> String {
    format!("type {name}\n    native {symbol}\n")
}

fn func(name: &str, sig: &str, implementation: &str) -> String {
    format!("fn {name}{sig}\n    effects none\n    errors none\n    {implementation}\n")
}

#[test]
fn the_samples_form_a_library() {
    let lib = library(&[("sample/identity.sig", IDENTITY), ("sample/http.sig", HTTP)]).unwrap();
    let files: Vec<_> = lib.modules().iter().map(|m| m.file()).collect();
    assert_eq!(
        files,
        ["sample/http.sig", "sample/identity.sig"],
        "ordered by name"
    );
    assert_eq!(lib.module("std.http").unwrap().file(), "sample/http.sig");
    assert!(
        lib.module("std.identity").is_none(),
        "a prelude label is not a module"
    );
    let prelude: Vec<_> = lib.prelude().map(|m| m.namespace()).collect();
    assert_eq!(prelude, [Namespace::Prelude { label: "identity" }]);
}

#[test]
fn the_order_of_the_files_given_does_not_matter() {
    let a = "module std.a\n";
    let b = "prelude b\n";
    let c = "module std.c\n";
    let one = library(&[("x/c.sig", c), ("a.sig", a), ("b.sig", b)]).unwrap();
    let two = library(&[("b.sig", b), ("x/c.sig", c), ("a.sig", a)]).unwrap();
    assert_eq!(one, two);
    let files: Vec<_> = one.modules().iter().map(|m| m.file()).collect();
    assert_eq!(files, ["a.sig", "b.sig", "x/c.sig"]);
}

#[test]
fn a_library_may_be_empty() {
    let lib = library(&[]).unwrap();
    assert!(lib.modules().is_empty());
    assert!(Library::new(Vec::new()).is_ok());
}

#[test]
fn a_file_is_named_after_its_header() {
    assert!(library(&[("core/deep/math.sig", "module std.math\n")]).is_ok());
    assert!(library(&[("text.sig", "prelude text\n")]).is_ok());
    assert!(library(&[("core\\text.sig", "prelude text\n")]).is_ok());
    for (file, text, expected, column) in [
        ("maths.sig", "module std.math\n", "math.sig", 8),
        ("math.txt", "module std.math\n", "math.sig", 8),
        ("math", "module std.math\n", "math.sig", 8),
        ("core/math.sig/x.sig", "module std.math\n", "math.sig", 8),
        ("Text.sig", "prelude text\n", "text.sig", 9),
        ("std.math.sig", "module std.math\n", "math.sig", 8),
    ] {
        let (kind, f, line, col) = fault(&[(file, text)]);
        assert_eq!(
            kind,
            K::FileName {
                expected: expected.to_owned()
            },
            "{file}"
        );
        assert_eq!((f.as_str(), line, col), (file, 1, column));
    }
}

#[test]
fn a_module_is_one_file() {
    let (kind, file, line, column) = fault(&[
        ("b/math.sig", "# second\nmodule std.math\n"),
        ("a/math.sig", "module std.math\n"),
    ]);
    assert_eq!((file.as_str(), line, column), ("b/math.sig", 2, 8));
    assert_eq!(
        duplicate(kind),
        (
            DuplicateKind::Module,
            "std.math".to_owned(),
            ("a/math.sig".to_owned(), 1, 8)
        )
    );
}

#[test]
fn a_prelude_label_is_used_once() {
    let (kind, file, ..) = fault(&[
        ("a/text.sig", "prelude text\n"),
        ("b/text.sig", "prelude text\n"),
    ]);
    assert_eq!(file, "b/text.sig");
    assert_eq!(
        duplicate(kind),
        (
            DuplicateKind::PreludePart,
            "text".to_owned(),
            ("a/text.sig".to_owned(), 1, 9)
        )
    );
    // A prelude label may be the same word as a module's last segment. Both
    // files then have the same name, so they sit in different directories.
    assert!(
        library(&[
            ("a/text.sig", "prelude text\n"),
            ("b/text.sig", "module std.text\n")
        ])
        .is_ok()
    );
}

#[test]
fn types_are_unique_in_a_namespace() {
    let one = format!("module std.a\n{}\n{}", ty("T", "t1"), ty("T", "t2"));
    let (kind, file, line, column) = fault(&[("a.sig", &one)]);
    assert_eq!((file.as_str(), line, column), ("a.sig", 5, 6));
    assert_eq!(
        duplicate(kind),
        (
            DuplicateKind::Type,
            "T".to_owned(),
            ("a.sig".to_owned(), 2, 6)
        )
    );

    // The prelude is one namespace across its parts.
    let a = format!("prelude a\n{}", ty("T", "t1"));
    let b = format!("prelude b\n{}", ty("T", "t2"));
    let (kind, file, ..) = fault(&[("b.sig", &b), ("a.sig", &a)]);
    assert_eq!(file, "b.sig");
    assert_eq!(duplicate(kind).0, DuplicateKind::Type);

    // Different namespaces may hold the same type name.
    let m1 = format!("module std.m1\n{}", ty("T", "t3"));
    let m2 = format!("module std.m2\n{}", ty("T", "t4"));
    assert!(library(&[("a.sig", &a), ("m1.sig", &m1), ("m2.sig", &m2)]).is_ok());
}

#[test]
fn functions_are_unique_by_name_and_signature_in_a_namespace() {
    let text = format!(
        "prelude a\n{}{}{}",
        func("len", "(xs: [T]) -> int", "native len_list"),
        func("len", "(s: str) -> int", "native len_str"),
        func("Password.len", "(s: str) -> int", "native len_password"),
    );
    assert!(
        library(&[("a.sig", &text)]).is_ok(),
        "overloads by signature"
    );

    let b = format!(
        "prelude b\n\n{}",
        func("len", "(s: str) -> int", "native len_str_2")
    );
    let (kind, file, line, column) = fault(&[("a.sig", &text), ("b.sig", &b)]);
    assert_eq!((file.as_str(), line, column), ("b.sig", 3, 4));
    assert_eq!(
        duplicate(kind),
        (
            DuplicateKind::Function,
            "len".to_owned(),
            ("a.sig".to_owned(), 6, 4)
        )
    );

    // Signatures are compared as text.
    let c = format!(
        "prelude c\n{}",
        func("len", "(s:str) -> int", "native len_str_3")
    );
    assert!(library(&[("a.sig", &text), ("c.sig", &c)]).is_ok());

    // The same function in two modules is two functions.
    let m1 = format!(
        "module std.m1\n{}",
        func("len", "(s: str) -> int", "native m1_len")
    );
    let m2 = format!(
        "module std.m2\n{}",
        func("len", "(s: str) -> int", "native m2_len")
    );
    assert!(library(&[("a.sig", &text), ("m1.sig", &m1), ("m2.sig", &m2)]).is_ok());
}

#[test]
fn native_symbols_are_unique_in_the_library() {
    let a = format!("module std.a\n{}", func("f", "() -> int", "native shared"));
    let b = format!("prelude b\n# x\n{}", ty("T", "shared"));
    let (kind, file, line, column) = fault(&[("a.sig", &a), ("b.sig", &b)]);
    assert_eq!((file.as_str(), line, column), ("b.sig", 4, 5));
    assert_eq!(
        duplicate(kind),
        (
            DuplicateKind::NativeSymbol,
            "shared".to_owned(),
            ("a.sig".to_owned(), 5, 5)
        )
    );
    // `prelude` implementations are not symbols.
    let c = format!(
        "prelude c\n{}{}",
        func("f", "() -> int", "prelude"),
        func("g", "() -> int", "prelude")
    );
    assert!(library(&[("c.sig", &c)]).is_ok());
}

#[test]
fn a_fault_in_a_file_comes_before_the_rules_between_files() {
    let (kind, file, ..) = fault(&[
        ("x.sig", "module std.y\n"),
        ("z.sig", "module std.z\nbad\n"),
    ]);
    assert_eq!(kind, K::UnknownLine);
    assert_eq!(file, "z.sig");
}

#[test]
fn library_new_checks_parsed_files() {
    let a = parse("q/a.sig", "prelude a\n").unwrap();
    let b = parse("r/a.sig", "prelude a\n").unwrap();
    let e = Library::new(vec![b, a]).unwrap_err();
    assert_eq!(e.file(), "r/a.sig");
    assert_eq!(
        e.to_string(),
        "r/a.sig:1:9: prelude label `a` is already declared at q/a.sig:1:9"
    );
}

#[test]
fn the_embedded_manifest_is_the_files_under_std_sig() {
    let files = std_files();
    assert!(
        files.windows(2).all(|w| w[0].path < w[1].path),
        "sorted by path"
    );
    for f in files {
        assert!(f.path.ends_with(".sig"), "{}", f.path);
        assert!(!f.path.contains('\\'), "{}", f.path);
        let disk = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../std/sig")
                .join(f.path),
        )
        .unwrap();
        assert_eq!(disk, f.text, "{} is embedded as it is on disk", f.path);
    }
    // Every .sig file on disk is embedded.
    fn walk(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let name = p.file_name().unwrap().to_str().unwrap().to_owned();
            if name.starts_with('.') {
                continue;
            }
            if p.is_dir() {
                walk(&p, root, out);
            } else if name.ends_with(".sig") {
                let rel = p.strip_prefix(root).unwrap();
                let parts: Vec<_> = rel
                    .components()
                    .map(|c| c.as_os_str().to_str().unwrap())
                    .collect();
                out.push(parts.join("/"));
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../std/sig");
    let mut on_disk = Vec::new();
    walk(&root, &root, &mut on_disk);
    on_disk.sort();
    let embedded: Vec<_> = files.iter().map(|f| f.path.to_owned()).collect();
    assert_eq!(embedded, on_disk);
}

#[test]
fn the_embedded_manifest_is_valid_and_canonical() {
    let lib = std_library().unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(lib.modules().len(), std_files().len());
    for m in lib.modules() {
        assert_eq!(m.to_string(), m.text(), "{} is in canonical form", m.file());
    }
    // Parsed once: the same library every time.
    assert!(std::ptr::eq(lib, std_library().unwrap()));
}
