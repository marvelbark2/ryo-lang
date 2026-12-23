//! Black-box compile-fail tests of region values (T-RT-01), written by the
//! case writer: the trybuild-free equivalent of `compile_fail` doc-tests.
//!
//! Plan ch. 4.5 ("Leaving a turn") makes the region's lifetime part of a
//! region value's Rust type, so that keeping one past its region is a
//! compile error, and the T-RT-01 Done-when line asks for a compile-fail
//! test of exactly that for a `'static` structure. Plan ch. 4.5 also says
//! a task never leaves its worker, so region values are not `Send`.
//!
//! Each test compiles two snippets against the `ryo-rt` library this test
//! was built with, using the same `rustc` as Cargo: one that must be
//! rejected for a lifetime (or `Send`) reason, and a twin that differs only
//! in that respect and must compile. The twin proves the snippet is valid
//! apart from what is tested, so a missing library or a broken snippet
//! fails the test instead of passing it.
//!
//! The library is the one Cargo's fingerprints say this test was linked
//! with. Those files are not a stable interface: if their layout is missing
//! or unreadable, the tests fall back to the newest library by modification
//! time and say so on standard error; if they are readable and name a
//! library other than any in the build directory, the test
//! `the_library_compiled_against_is_the_one_linked` fails. Nothing else is
//! skipped: if no library or no compiler can be found, the tests fail and
//! say why. Under Miri, which cannot start processes, the tests are
//! ignored.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::SystemTime;

/// What compiling a snippet needs.
struct Toolchain {
    rustc: PathBuf,
    /// The `ryo-rt` library (`--extern ryo_rt=…`).
    rlib: PathBuf,
    /// What Cargo's fingerprints said, which decided `rlib`.
    fingerprint: Fingerprint,
    /// An argument file of `-L dependency=…` lines: every directory of the
    /// build holding a library, among them `ryo-rt`'s own dependencies.
    /// `rustc` picks each dependency by the hash `ryo-rt` recorded.
    argfile: PathBuf,
    /// A directory of our own for sources and outputs.
    scratch: PathBuf,
}

fn modified(p: &Path) -> SystemTime {
    fs::metadata(p)
        .and_then(|m| m.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

/// The newest modification time of any file under `dir`.
fn newest_under(dir: &Path) -> SystemTime {
    let mut newest = SystemTime::UNIX_EPOCH;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                newest = newest.max(modified(&p));
            }
        }
    }
    newest
}

/// What Cargo's fingerprints say about the `ryo-rt` library this test
/// binary was linked with.
#[derive(Debug, PartialEq)]
enum Fingerprint {
    /// They name this library: exactly the one the test was linked with.
    Names(PathBuf),
    /// They are readable and name the library by a fingerprint that no
    /// `ryo-rt` library of the build directory has (or whose file is gone):
    /// the library found is not the one linked. The test fails.
    Contradicts(String),
    /// Their layout is missing or shaped otherwise. They are not a stable
    /// interface, so this says nothing about `ryo-rt`: the caller falls
    /// back to modification times and says so.
    Unreadable(String),
}

/// The `ryo-rt` library this test binary (`exe`, under the profile
/// directory `profile`) was linked with, read from Cargo's fingerprints:
/// the test unit's fingerprint lists the fingerprint of each dependency it
/// was built against, and the library unit whose own fingerprint file holds
/// that value (as little-endian hex) is the one.
fn linked_rlib(exe: &Path, profile: &Path) -> Fingerprint {
    use Fingerprint::{Contradicts, Names, Unreadable};
    let pkg = env!("CARGO_PKG_NAME");
    let Some(unit_hash) = exe
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.rsplit_once('-'))
        .map(|(_, h)| h.to_owned())
    else {
        return Unreadable(format!("no unit hash in {}", exe.display()));
    };
    // The test unit's fingerprint directory, in either layout.
    let mut fingerprint_dirs = vec![
        profile
            .join(".fingerprint")
            .join(format!("{pkg}-{unit_hash}")),
    ];
    if let Some(unit) = exe.parent().and_then(Path::parent) {
        fingerprint_dirs.insert(0, unit.join("fingerprint"));
    }
    let Some(json) = fingerprint_dirs.iter().find_map(|d| {
        fs::read_dir(d).ok()?.flatten().find_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            (name.starts_with("test-") && name.ends_with(".json"))
                .then(|| fs::read_to_string(e.path()).ok())
                .flatten()
        })
    }) else {
        return Unreadable(format!(
            "no test fingerprint in {}",
            fingerprint_dirs
                .iter()
                .map(|d| d.display().to_string())
                .collect::<Vec<_>>()
                .join(" or ")
        ));
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&json) else {
        return Unreadable("the test fingerprint is not JSON".to_owned());
    };
    let Some(fp) = v["deps"].as_array().and_then(|deps| {
        deps.iter().find_map(|d| {
            let d = d.as_array()?;
            (d.get(1)?.as_str()? == "ryo_rt")
                .then(|| d.get(3)?.as_u64())
                .flatten()
        })
    }) else {
        return Unreadable("the test fingerprint lists no `ryo_rt` dependency".to_owned());
    };
    let want = format!("{:016x}", fp.swap_bytes());
    // Every library unit's fingerprint file with its unit hash and where
    // its library would be: the newer layout
    // (`build/ryo-rt/<hash>/{fingerprint,out}`), then the classic one
    // (`.fingerprint/ryo-rt-<hash>` and `deps`).
    let mut units: Vec<(PathBuf, PathBuf)> = Vec::new();
    if let Ok(dirs) = fs::read_dir(profile.join("build").join(pkg)) {
        for unit in dirs.flatten() {
            let unit = unit.path();
            let hash = unit.file_name().map(|h| h.to_string_lossy().into_owned());
            if let Some(hash) = hash {
                units.push((
                    unit.join("fingerprint").join("lib-ryo_rt"),
                    unit.join("out").join(format!("libryo_rt-{hash}.rlib")),
                ));
            }
        }
    }
    if let Ok(dirs) = fs::read_dir(profile.join(".fingerprint")) {
        for unit in dirs.flatten() {
            let name = unit.file_name().to_string_lossy().into_owned();
            if let Some(hash) = name.strip_prefix(&format!("{pkg}-")) {
                units.push((
                    unit.path().join("lib-ryo_rt"),
                    profile.join("deps").join(format!("libryo_rt-{hash}.rlib")),
                ));
            }
        }
    }
    let mut readable = 0;
    for (fingerprint, rlib) in &units {
        let Ok(text) = fs::read_to_string(fingerprint) else {
            continue;
        };
        readable += 1;
        if text.trim() == want {
            return if rlib.is_file() {
                Names(rlib.clone())
            } else {
                Contradicts(format!(
                    "they name the library of {}, which is not there",
                    fingerprint.display()
                ))
            };
        }
    }
    if readable == 0 {
        return Unreadable(format!(
            "no library fingerprint `lib-ryo_rt` under {}",
            profile.display()
        ));
    }
    Contradicts(format!(
        "they name fingerprint {want}, which none of the {readable} `ryo-rt` libraries under {} has",
        profile.display()
    ))
}

fn toolchain() -> &'static Toolchain {
    static T: OnceLock<Toolchain> = OnceLock::new();
    T.get_or_init(|| {
        let exe = std::env::current_exe().expect("the test knows its own path");
        // `<profile>/deps/<test>` (Cargo's classic layout) or
        // `<profile>/build/<package>/<hash>/out/<test>` (the newer one).
        let profile = exe
            .ancestors()
            .find(|a| {
                matches!(
                    a.file_name().and_then(|n| n.to_str()),
                    Some("deps" | "build")
                )
            })
            .and_then(Path::parent)
            .unwrap_or_else(|| panic!("no `deps` or `build` directory above {}", exe.display()))
            .to_path_buf();
        let mut dirs: Vec<PathBuf> = Vec::new();
        let deps = profile.join("deps");
        if deps.is_dir() {
            dirs.push(deps);
        }
        if let Ok(packages) = fs::read_dir(profile.join("build")) {
            for package in packages.flatten() {
                let Ok(units) = fs::read_dir(package.path()) else {
                    continue;
                };
                for unit in units.flatten() {
                    let out = unit.path().join("out");
                    if out.is_dir() {
                        dirs.push(out);
                    }
                }
            }
        }
        let mut search = Vec::new();
        let mut rlibs = Vec::new();
        for dir in &dirs {
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            let mut has_lib = false;
            for e in entries.flatten() {
                let name = e.file_name();
                let name = name.to_string_lossy();
                // A procedural macro that a dependency uses is a dynamic
                // library, alone in its directory.
                let is_rust = name.ends_with(".rlib") || name.ends_with(".rmeta");
                if name.starts_with("lib") && is_rust
                    || name.ends_with(std::env::consts::DLL_SUFFIX)
                {
                    has_lib = true;
                }
                if name.starts_with("libryo_rt-") && name.ends_with(".rlib") {
                    rlibs.push(e.path());
                }
            }
            if has_lib {
                search.push(dir.clone());
            }
        }
        // Other builds of `ryo-rt` share the directory (another package's
        // tests build it as a dependency, at any time), so the newest
        // library is not necessarily ours. Take the one Cargo's
        // fingerprints say this binary was linked with; failing that, the
        // newest library built from the current sources (no older than any
        // file of `src/`) and before this test binary was linked (no newer
        // than it): one built later belongs to another build.
        let exe_time = modified(&exe);
        let src_time = newest_under(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
        let fingerprint = linked_rlib(&exe, &profile);
        let rlib = match &fingerprint {
            Fingerprint::Names(rlib) => rlib.clone(),
            Fingerprint::Unreadable(why) | Fingerprint::Contradicts(why) => {
                let rlib = rlibs
                    .into_iter()
                    .filter(|p| {
                        let m = modified(p);
                        src_time <= m && m <= exe_time
                    })
                    .max_by_key(|p| modified(p))
                    .unwrap_or_else(|| {
                        panic!(
                            "no libryo_rt-*.rlib under {} built from the current sources \
                             before {}",
                            profile.display(),
                            exe.display()
                        )
                    });
                eprintln!(
                    "bb_compile_fail: FALLBACK USED: Cargo's fingerprints did not name the \
                     `ryo-rt` library of this test ({why}); compiling against {}, the newest \
                     one by modification time",
                    rlib.display()
                );
                rlib
            }
        };

        let rustc = std::env::var_os("RUSTC")
            .map(PathBuf::from)
            .or_else(|| {
                let sibling = Path::new(env!("CARGO"))
                    .with_file_name(format!("rustc{}", std::env::consts::EXE_SUFFIX));
                sibling.is_file().then_some(sibling)
            })
            .unwrap_or_else(|| PathBuf::from("rustc"));

        let scratch = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ryo-rt-bb_compile_fail");
        fs::create_dir_all(&scratch).expect("the target's tmp directory is writable");
        let argfile = scratch.join("search-paths.args");
        let lines: Vec<String> = search
            .iter()
            .map(|d| format!("-Ldependency={}", d.display()))
            .collect();
        fs::write(&argfile, lines.join("\n")).expect("write the argument file");
        Toolchain {
            rustc,
            rlib,
            fingerprint,
            argfile,
            scratch,
        }
    })
}

/// Compiles `src` as a library crate (type-checking and borrow-checking
/// only) and returns the compiler's diagnostics on failure.
fn compile(name: &str, src: &str) -> Result<(), String> {
    let t = toolchain();
    let dir = t.scratch.join(name);
    fs::create_dir_all(&dir).expect("create the snippet's directory");
    let file = dir.join("snippet.rs");
    fs::write(&file, src).expect("write the snippet");
    let output = Command::new(&t.rustc)
        .args([
            "--edition",
            "2024",
            "--crate-type",
            "lib",
            "--emit=metadata",
        ])
        .args(["--color", "never", "-A", "warnings"])
        .arg("--crate-name")
        .arg(format!("bb_{name}"))
        .arg("--out-dir")
        .arg(&dir)
        .arg("--extern")
        .arg(format!("ryo_rt={}", t.rlib.display()))
        .arg(format!("@{}", t.argfile.display()))
        .arg(&file)
        .output()
        .unwrap_or_else(|e| panic!("cannot run {}: {e}", t.rustc.display()));
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).into_owned())
    }
}

/// Diagnostics that mean the snippet itself is broken (a name that does
/// not resolve, a crate that does not load), not what the test is about.
const BROKEN: [&str; 7] = [
    "E0412", "E0425", "E0432", "E0433", "E0460", "E0463", "E0514",
];

/// `bad` must be rejected with one of `expected` among its diagnostics,
/// and `good`, its twin, must compile.
fn rejects(name: &str, bad: &str, good: &str, expected: &[&str]) {
    if let Err(e) = compile(&format!("{name}_twin"), good) {
        panic!("{name}: the compiling twin does not compile, so the test proves nothing:\n{e}");
    }
    match compile(name, bad) {
        Ok(()) => panic!("{name}: compiled, but plan ch. 4.5 says it must not:\n{bad}"),
        Err(e) => {
            for b in BROKEN {
                assert!(!e.contains(b), "{name}: the snippet is broken ({b}):\n{e}");
            }
            assert!(
                expected.iter().any(|x| e.contains(x)),
                "{name}: rejected, but not for the reason tested (expected one of {expected:?}):\n{e}"
            );
        }
    }
}

/// What borrow checking says when a value outlives its lifetime.
const LIFETIME: [&str; 5] = [
    "lifetime may not live long enough",
    "borrowed data escapes",
    "does not live long enough",
    "E0597",
    "E0521",
];

/// The snippets are compiled against exactly the library this test was
/// linked with, when Cargo's fingerprints can tell. If their layout is
/// missing or unreadable (a Cargo release may change it), this test says so
/// on standard error and passes, and every test runs on the fallback; if
/// they are readable and contradict the build directory, it fails.
#[test]
#[cfg_attr(miri, ignore)] // reads the build directory
fn the_library_compiled_against_is_the_one_linked() {
    let t = toolchain();
    match &t.fingerprint {
        Fingerprint::Names(rlib) => assert_eq!(rlib, &t.rlib),
        Fingerprint::Unreadable(why) => eprintln!(
            "bb_compile_fail: FALLBACK USED: Cargo's fingerprint layout is missing or \
             unreadable ({why}), likely after a Cargo upgrade: the snippets compile \
             against {}, chosen by modification time. Update `linked_rlib` in this file \
             to pin the library again; the twin compiles and the `compile_fail` \
             doc-tests on `Val` and `Owned` still cover the Done-when line.",
            t.rlib.display()
        ),
        Fingerprint::Contradicts(why) => panic!(
            "Cargo's fingerprints are readable but name a `ryo-rt` library other than \
             the ones in the build directory ({why}): the library the snippets would \
             compile against ({}, by modification time) is not the one this test was \
             linked with. Rebuild with `cargo test -p ryo-rt`.",
            t.rlib.display()
        ),
    }
}

/// `linked_rlib` on a made-up build directory: each of its three answers,
/// in both layouts Cargo has used.
#[test]
#[cfg_attr(miri, ignore)] // writes and reads the build directory
fn fingerprints_name_the_library_or_say_why_not() {
    const FP: u64 = 0x0123_4567_89ab_cdef;
    let hex = |fp: u64| format!("{:016x}", fp.swap_bytes());
    let json = format!(r#"{{"deps":[[1,"ryo_base",false,7],[2,"ryo_rt",false,{FP}]]}}"#);
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("ryo-rt-bb_compile_fail")
        .join(format!("fixture-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let write = |p: PathBuf, text: &str| {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    };

    // The newer layout: `build/ryo-rt/<hash>/{fingerprint,out}`.
    let profile = root.join("newer");
    let unit = profile.join("build/ryo-rt/1111111111111111");
    let exe = unit.join("out/bb_compile_fail-1111111111111111");
    assert!(matches!(
        linked_rlib(&exe, &profile),
        Fingerprint::Unreadable(_)
    ));
    let test_json = unit.join("fingerprint/test-integration-test-bb_compile_fail.json");
    write(test_json.clone(), "not json");
    assert!(matches!(
        linked_rlib(&exe, &profile),
        Fingerprint::Unreadable(_)
    ));
    write(test_json.clone(), r#"{"deps":[]}"#);
    assert!(matches!(
        linked_rlib(&exe, &profile),
        Fingerprint::Unreadable(_)
    ));
    write(test_json, &json);
    assert!(
        matches!(linked_rlib(&exe, &profile), Fingerprint::Unreadable(_)),
        "no library fingerprint at all"
    );
    let lib = profile.join("build/ryo-rt/2222222222222222");
    write(lib.join("fingerprint/lib-ryo_rt"), &hex(FP + 1));
    assert!(
        matches!(linked_rlib(&exe, &profile), Fingerprint::Contradicts(_)),
        "the only library has another fingerprint"
    );
    write(lib.join("fingerprint/lib-ryo_rt"), &hex(FP));
    assert!(
        matches!(linked_rlib(&exe, &profile), Fingerprint::Contradicts(_)),
        "the named library's file is gone"
    );
    let rlib = lib.join("out/libryo_rt-2222222222222222.rlib");
    write(rlib.clone(), "");
    assert_eq!(linked_rlib(&exe, &profile), Fingerprint::Names(rlib));

    // The classic layout: `.fingerprint/ryo-rt-<hash>` and `deps`.
    let profile = root.join("classic");
    let exe = profile.join("deps/bb_compile_fail-3333333333333333");
    write(
        profile.join(
            ".fingerprint/ryo-rt-3333333333333333/test-integration-test-bb_compile_fail.json",
        ),
        &json,
    );
    write(
        profile.join(".fingerprint/ryo-rt-4444444444444444/lib-ryo_rt"),
        &hex(FP),
    );
    let rlib = profile.join("deps/libryo_rt-4444444444444444.rlib");
    write(rlib.clone(), "");
    assert_eq!(linked_rlib(&exe, &profile), Fingerprint::Names(rlib));

    fs::remove_dir_all(&root).unwrap();
}

// ------------------------------------------------------------- 'static structures

/// The Done-when line: keeping a `Val` in a structure whose type names
/// `'static` (here a cache) does not compile.
#[test]
#[cfg_attr(miri, ignore)] // starts a compiler
fn a_val_cannot_be_stored_in_a_static_structure() {
    rejects(
        "val_in_static_struct",
        r#"
use ryo_rt::abi::Val;
pub struct Cache {
    pub kept: Vec<Val<'static>>,
}
pub fn keep<'r>(cache: &mut Cache, v: Val<'r>) {
    cache.kept.push(v);
}
"#,
        r#"
use ryo_rt::abi::Val;
pub struct Cache<'r> {
    pub kept: Vec<Val<'r>>,
}
pub fn keep<'r>(cache: &mut Cache<'r>, v: Val<'r>) {
    cache.kept.push(v);
}
"#,
        &LIFETIME,
    );
}

/// The same for a count of a region object kept in a thread-local
/// registry, which lives as long as the thread.
#[test]
#[cfg_attr(miri, ignore)] // starts a compiler
fn an_owned_cannot_be_kept_in_a_thread_local() {
    rejects(
        "owned_in_thread_local",
        r#"
use std::cell::RefCell;
use ryo_rt::abi::Owned;
thread_local! {
    static KEPT: RefCell<Vec<Owned<'static>>> = const { RefCell::new(Vec::new()) };
}
pub fn keep<'r>(v: Owned<'r>) {
    KEPT.with(|k| k.borrow_mut().push(v));
}
"#,
        r#"
use std::cell::RefCell;
use ryo_rt::abi::Owned;
thread_local! {
    static KEPT: RefCell<Vec<Owned<'static>>> = const { RefCell::new(Vec::new()) };
}
pub fn keep(v: Owned<'static>) {
    KEPT.with(|k| k.borrow_mut().push(v));
}
"#,
        &LIFETIME,
    );
}

/// A value made in a region cannot be boxed as `dyn Any`, which is
/// `'static`; a copy of its bytes can (plan ch. 4.5: values leave a turn
/// as copies or encoded bytes).
#[test]
#[cfg_attr(miri, ignore)] // starts a compiler
fn a_region_value_cannot_escape_into_a_static_box() {
    rejects(
        "value_into_box_any",
        r#"
use std::any::Any;
use ryo_rt::abi::testing::TestArena;
use ryo_rt::abi::{NativeCx, NewObj};
use ryo_rt::desc::{DescId, DescTable};
pub fn escape(descs: &DescTable, arena: &TestArena) -> Box<dyn Any> {
    let mut host = arena.host(descs);
    let mut cx = NativeCx::new(&mut host);
    let v = NewObj::byte_string(&mut cx, &descs[DescId::STR], b"hi").unwrap();
    Box::new(v)
}
"#,
        r#"
use std::any::Any;
use ryo_rt::abi::testing::TestArena;
use ryo_rt::abi::{NativeCx, NewObj};
use ryo_rt::desc::{DescId, DescTable};
pub fn escape(descs: &DescTable, arena: &TestArena) -> Box<dyn Any> {
    let mut host = arena.host(descs);
    let mut cx = NativeCx::new(&mut host);
    let v = NewObj::byte_string(&mut cx, &descs[DescId::STR], b"hi").unwrap();
    Box::new(v.val().bytes().unwrap().to_vec())
}
"#,
        &LIFETIME,
    );
}

/// A future that waits on region values is bounded by the region: it
/// cannot be turned into a `'static` one and handed to anything that
/// outlives the turn.
#[test]
#[cfg_attr(miri, ignore)] // starts a compiler
fn a_native_future_cannot_be_detached_from_its_region() {
    rejects(
        "future_detached",
        r#"
use ryo_rt::abi::NativeFuture;
pub fn detach<'r>(f: NativeFuture<'r>) -> NativeFuture<'static> {
    f
}
"#,
        r#"
use ryo_rt::abi::NativeFuture;
pub fn detach<'r>(f: NativeFuture<'r>) -> NativeFuture<'r> {
    f
}
"#,
        &LIFETIME,
    );
}

// ------------------------------------------------------------- longer-lived holders

/// A value cannot outlive its region: here the region is a `TestArena`
/// that is dropped while a value made in it is still held.
#[test]
#[cfg_attr(miri, ignore)] // starts a compiler
fn a_value_cannot_outlive_its_region() {
    rejects(
        "outlives_arena",
        r#"
use ryo_rt::abi::testing::TestArena;
use ryo_rt::abi::{NativeCx, NewObj, Owned};
use ryo_rt::desc::{DescBuilder, DescId};
pub fn outlive() -> usize {
    let descs = DescBuilder::new().build().unwrap();
    let kept: Owned<'_>;
    {
        let arena = TestArena::new();
        let mut host = arena.host(&descs);
        let mut cx = NativeCx::new(&mut host);
        kept = NewObj::byte_string(&mut cx, &descs[DescId::STR], b"hi").unwrap();
    }
    kept.val().bytes().unwrap().len()
}
"#,
        r#"
use ryo_rt::abi::testing::TestArena;
use ryo_rt::abi::{NativeCx, NewObj, Owned};
use ryo_rt::desc::{DescBuilder, DescId};
pub fn outlive() -> usize {
    let descs = DescBuilder::new().build().unwrap();
    let n;
    {
        let arena = TestArena::new();
        let mut host = arena.host(&descs);
        let mut cx = NativeCx::new(&mut host);
        let kept: Owned<'_> = NewObj::byte_string(&mut cx, &descs[DescId::STR], b"hi").unwrap();
        n = kept.val().bytes().unwrap().len();
    }
    n
}
"#,
        &["E0597", "does not live long enough"],
    );
}

/// An object of a longer-lived region cannot be given a value of a
/// shorter-lived one (the field would dangle when the shorter region
/// ends); the reverse is allowed.
#[test]
#[cfg_attr(miri, ignore)] // starts a compiler
fn a_longer_lived_object_cannot_hold_a_shorter_lived_value() {
    rejects(
        "longer_object_shorter_value",
        r#"
use ryo_rt::abi::{NewObj, Owned};
pub fn store<'long: 'short, 'short>(obj: &mut NewObj<'long>, v: Owned<'short>) {
    let _ = obj.set(0, v);
}
"#,
        r#"
use ryo_rt::abi::{NewObj, Owned};
pub fn store<'long: 'short, 'short>(obj: &mut NewObj<'short>, v: Owned<'long>) {
    let _ = obj.set(0, v);
}
"#,
        &LIFETIME,
    );
    rejects(
        "longer_list_shorter_value",
        r#"
use ryo_rt::abi::{NewObj, Owned};
pub fn push<'long: 'short, 'short>(list: &mut NewObj<'long>, v: Owned<'short>) {
    let _ = list.push(v);
}
"#,
        r#"
use ryo_rt::abi::{NewObj, Owned};
pub fn push<'long: 'short, 'short>(list: &mut NewObj<'short>, v: Owned<'long>) {
    let _ = list.push(v);
}
"#,
        &LIFETIME,
    );
}

/// A native call's result cannot be a value of a region shorter than the
/// caller's.
#[test]
#[cfg_attr(miri, ignore)] // starts a compiler
fn a_result_cannot_come_from_a_shorter_lived_region() {
    rejects(
        "result_from_shorter_region",
        r#"
use ryo_rt::abi::{Owned, Results};
pub fn give<'long: 'short, 'short>(r: &mut Results<'_, 'long>, v: Owned<'short>) {
    let _ = r.put(v);
}
"#,
        r#"
use ryo_rt::abi::{Owned, Results};
pub fn give<'long: 'short, 'short>(r: &mut Results<'_, 'short>, v: Owned<'long>) {
    let _ = r.put(v);
}
"#,
        &LIFETIME,
    );
}

// ------------------------------------------------------------- threads

/// Plan ch. 4.5: "a task never leaves its worker". A region value cannot
/// be sent to another thread, even one that lives for `'static`; a copy of
/// its bytes can.
#[test]
#[cfg_attr(miri, ignore)] // starts a compiler
fn region_values_cannot_be_sent_to_another_thread() {
    let send = ["E0277", "cannot be sent between threads safely"];
    rejects(
        "val_to_thread",
        r#"
use ryo_rt::abi::Val;
pub fn give(v: Val<'static>) -> usize {
    std::thread::spawn(move || v.count() as usize).join().unwrap()
}
"#,
        r#"
use ryo_rt::abi::Val;
pub fn give(v: Val<'static>) -> usize {
    let n = v.count() as usize;
    std::thread::spawn(move || n).join().unwrap()
}
"#,
        &send,
    );
    rejects(
        "owned_to_thread",
        r#"
use ryo_rt::abi::Owned;
pub fn give(v: Owned<'static>) -> usize {
    std::thread::spawn(move || v.val().count() as usize).join().unwrap()
}
"#,
        r#"
use ryo_rt::abi::Owned;
pub fn give(v: Owned<'static>) -> usize {
    let bytes = v.val().bytes().map(<[u8]>::to_vec);
    std::thread::spawn(move || bytes.map_or(0, |b| b.len())).join().unwrap()
}
"#,
        &send,
    );
}
