//! Case-writer test (T-SL-01) of "the build embeds every std/sig file"
//! (`std/sig/README.md` section 1): every file whose name ends in `.sig`,
//! anywhere below `std/sig/`, is embedded, and nothing else; names starting
//! with `.` are ignored; the files come ordered by path.
//!
//! The repository's `std/sig/` holds no `.sig` file yet, so a comparison of
//! `std_files()` with the tree would check nothing. This test compiles the
//! crate's `build.rs` on its own (it uses only `std`), runs it over an
//! invented `std/sig/` tree, and reads the generated array through a small
//! program that declares `ManifestFile` as `ryo_sig` does.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn rustc() -> Command {
    let mut c = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
    // Inside the workspace, so that its toolchain is used.
    c.current_dir(env!("CARGO_MANIFEST_DIR"));
    c
}

#[track_caller]
fn run(c: &mut Command) -> String {
    let out = c.output().unwrap_or_else(|e| panic!("{c:?}: {e}"));
    assert!(
        out.status.success(),
        "{c:?} failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("UTF-8 output")
}

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

#[test]
fn the_build_embeds_every_sig_file_below_std_sig_and_nothing_else() {
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("cases_embed");
    let _ = fs::remove_dir_all(&tmp);
    let fake = tmp.join("fake");
    let crate_dir = fake.join("crates").join("ryo-sig");
    let sig = fake.join("std").join("sig");
    let out_dir = tmp.join("out");
    fs::create_dir_all(&crate_dir).unwrap();
    fs::create_dir_all(&out_dir).unwrap();

    let embedded = [
        ("alpha.sig", "prelude alpha\n"),
        ("core-x.sig", "module std.core_x\n"),
        (
            "core/beta.sig",
            "prelude beta\n# \"quotes\" and \\ backslashes\n",
        ),
        ("core/deep/gamma.sig", "module std.gamma\n"),
        ("zeta.sig", "prelude zeta\n"),
    ];
    for (rel, text) in embedded {
        write(&sig, rel, text);
    }
    for (rel, text) in [
        ("README.md", "# not a manifest\n"),
        ("notes.txt", "not a manifest\n"),
        ("beta.sig.bak", "prelude bak\n"),
        ("upper.SIG", "prelude upper\n"),
        (".hidden.sig", "prelude hidden\n"),
        (".dir/delta.sig", "prelude delta\n"),
        ("core/.swap.sig", "prelude swap\n"),
    ] {
        write(&sig, rel, text);
    }

    // Compile and run the build script.
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("build.rs");
    let exe = tmp.join("embed_build");
    run(rustc()
        .args([
            "--edition",
            "2024",
            "--crate-type",
            "bin",
            "--crate-name",
            "embed_build",
        ])
        .arg("-o")
        .arg(&exe)
        .arg(&script));
    let printed = run(Command::new(&exe)
        .env("CARGO_MANIFEST_DIR", &crate_dir)
        .env("OUT_DIR", &out_dir));
    assert!(
        printed
            .lines()
            .any(|l| l.starts_with("cargo:rerun-if-changed=") && l.contains("sig")),
        "the script asks to be rerun when std/sig changes:\n{printed}"
    );

    // Read the generated array.
    let generated = out_dir.join("std_sig.rs");
    assert!(generated.is_file(), "std_sig.rs is written");
    let check = tmp.join("check.rs");
    fs::write(
        &check,
        format!(
            "struct ManifestFile {{ path: &'static str, text: &'static str }}\n\
             static FILES: &[ManifestFile] = include!({:?});\n\
             fn main() {{ for f in FILES {{ println!(\"{{:?}} {{:?}}\", f.path, f.text); }} }}\n",
            generated.to_str().expect("a UTF-8 path")
        ),
    )
    .unwrap();
    let check_exe = tmp.join("check");
    run(rustc()
        .args([
            "--edition",
            "2024",
            "--crate-type",
            "bin",
            "--crate-name",
            "check",
        ])
        .arg("-o")
        .arg(&check_exe)
        .arg(&check));
    let listed = run(&mut Command::new(&check_exe));
    let want: Vec<String> = embedded
        .iter()
        .map(|(rel, text)| format!("{rel:?} {text:?}"))
        .collect();
    let got: Vec<&str> = listed.lines().collect();
    assert_eq!(
        got, want,
        "exactly the `.sig` files, by path relative to std/sig with `/`, in byte order, with their text"
    );
    let _ = fs::remove_dir_all(&tmp);
}
