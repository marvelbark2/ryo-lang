//! Workspace checks for the Ryo 1.0 tree.
//!
//! Commands:
//! - `cargo xtask layering`      fail on any workspace dependency edge not permitted by plan ch. 4.2
//! - `cargo xtask unsafe-audit`  fail on `unsafe` outside the crates of plan ch. 4.5
//!
//! Both read the workspace through `cargo metadata` and the file system only.
//! Other workspace tools are separate binaries under `src/bin/`, so that
//! parallel tasks never edit this file.
//!
//! The workspace they check is found when they run (see [`workspace_root`]),
//! never from a path compiled into the binary: two checkouts that share one
//! target directory can share one compiled `xtask`, and each must still check
//! its own tree.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

mod layering;
mod unsafe_audit;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let run: fn(&Path) -> Result<(), String> = match args.first().map(String::as_str) {
        Some("layering") => layering::run,
        Some("unsafe-audit") => unsafe_audit::run,
        Some("help") | Some("--help") | None => {
            eprintln!("usage: cargo xtask <layering|unsafe-audit>");
            return ExitCode::from(if args.is_empty() { 2 } else { 0 });
        }
        Some(other) => {
            eprintln!("error: unknown xtask command `{other}`");
            return ExitCode::FAILURE;
        }
    };
    match workspace_root().and_then(|root| run(&root)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

/// The root of the workspace to check, found at run time.
///
/// `cargo run` (and so `cargo xtask`) sets `CARGO_MANIFEST_DIR` in the
/// program's environment to this package's directory, `<root>/xtask`, from
/// whatever directory it is started in; the root is that directory's parent.
/// When the variable is missing, or names a directory that is not this
/// package's (a variable inherited from some other cargo process), the root is
/// the workspace that `cargo locate-project --workspace` finds from the
/// current directory.
pub(crate) fn workspace_root() -> Result<PathBuf, String> {
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR");
    workspace_root_from(manifest_dir.as_deref(), || {
        let cwd = std::env::current_dir()
            .map_err(|e| format!("cannot read the current directory: {e}"))?;
        locate_workspace_root(&cwd)
    })
}

/// [`workspace_root`] with its inputs made explicit: `manifest_dir` is the
/// value of `CARGO_MANIFEST_DIR`, and `locate` is called only when that value
/// does not name this package's directory inside a workspace.
fn workspace_root_from(
    manifest_dir: Option<&OsStr>,
    locate: impl FnOnce() -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    match manifest_dir
        .filter(|d| !d.is_empty())
        .and_then(|d| root_of_xtask_dir(Path::new(d)))
    {
        Some(root) => Ok(root),
        None => locate(),
    }
}

/// The workspace root above `dir` if `dir` is this package's directory: its
/// `Cargo.toml` declares the package `xtask`, and its parent holds a
/// `Cargo.toml`. Otherwise `None`.
fn root_of_xtask_dir(dir: &Path) -> Option<PathBuf> {
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?;
    if !declares_package_xtask(&manifest) {
        return None;
    }
    let root = dir.parent()?;
    root.join("Cargo.toml")
        .is_file()
        .then(|| root.to_path_buf())
}

/// Whether a manifest's `[package]` table has `name = "xtask"`.
fn declares_package_xtask(manifest: &str) -> bool {
    let mut in_package = false;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            in_package = line == "[package]";
        } else if in_package && let Some(value) = line.strip_prefix("name") {
            let value = value.trim_start();
            if let Some(value) = value.strip_prefix('=') {
                return value.trim() == "\"xtask\"";
            }
        }
    }
    false
}

/// The workspace root that `cargo locate-project --workspace` finds from
/// `dir`: the directory of the workspace's `Cargo.toml`.
fn locate_workspace_root(dir: &Path) -> Result<PathBuf, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let out = Command::new(cargo)
        .args(["locate-project", "--workspace", "--message-format", "plain"])
        .current_dir(dir)
        .output()
        .map_err(|e| format!("cannot run cargo locate-project: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cannot find the workspace root from {}: cargo locate-project failed: {}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    root_from_locate_output(&out.stdout)
}

/// The workspace root from the output of `cargo locate-project --workspace
/// --message-format plain`, which is the path of the workspace's `Cargo.toml`.
fn root_from_locate_output(stdout: &[u8]) -> Result<PathBuf, String> {
    let text = String::from_utf8_lossy(stdout);
    let manifest = Path::new(text.trim());
    match manifest.parent() {
        Some(root) if manifest.file_name() == Some(OsStr::new("Cargo.toml")) => {
            Ok(root.to_path_buf())
        }
        _ => Err(format!(
            "cargo locate-project printed `{}`, not the path of a Cargo.toml",
            text.trim()
        )),
    }
}

/// One workspace package as `cargo metadata` describes it.
#[derive(Debug, Clone)]
pub(crate) struct Package {
    pub name: String,
    pub manifest_dir: PathBuf,
    /// Names of workspace packages this one depends on (normal, build and dev kinds).
    pub workspace_deps: BTreeSet<String>,
    /// Source files of the package's library and binary targets (its crate
    /// roots in the sense of plan ch. 4.5), as `cargo metadata` resolves them,
    /// so `src/bin/<name>/main.rs` and `[[bin]] path = ...` are covered.
    pub lib_and_bin_roots: Vec<PathBuf>,
}

/// Reads the workspace packages through `cargo metadata --no-deps`.
pub(crate) fn workspace_packages(root: &Path) -> Result<BTreeMap<String, Package>, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let out = Command::new(cargo)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .current_dir(root)
        .output()
        .map_err(|e| format!("cannot run cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("cargo metadata output is not JSON: {e}"))?;
    let members: BTreeSet<String> = v["workspace_members"]
        .as_array()
        .ok_or("cargo metadata: no workspace_members")?
        .iter()
        .filter_map(|m| m.as_str().map(str::to_string))
        .collect();
    let mut names = BTreeSet::new();
    let mut raw = Vec::new();
    for p in v["packages"]
        .as_array()
        .ok_or("cargo metadata: no packages")?
    {
        let id = p["id"].as_str().unwrap_or_default();
        if !members.contains(id) {
            continue;
        }
        let name = p["name"].as_str().unwrap_or_default().to_string();
        names.insert(name.clone());
        raw.push(p.clone());
    }
    let mut pkgs = BTreeMap::new();
    for p in raw {
        let name = p["name"].as_str().unwrap_or_default().to_string();
        let manifest = PathBuf::from(p["manifest_path"].as_str().unwrap_or_default());
        let manifest_dir = manifest.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut deps = BTreeSet::new();
        for d in p["dependencies"].as_array().into_iter().flatten() {
            let dn = d["name"].as_str().unwrap_or_default();
            // A dependency on a workspace member is a path dependency on it.
            if names.contains(dn) && d["path"].is_string() {
                deps.insert(dn.to_string());
            }
        }
        let mut roots: Vec<PathBuf> = p["targets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| {
                t["kind"].as_array().into_iter().flatten().any(|k| {
                    matches!(
                        k.as_str(),
                        Some(
                            "lib"
                                | "rlib"
                                | "dylib"
                                | "cdylib"
                                | "staticlib"
                                | "proc-macro"
                                | "bin"
                        )
                    )
                })
            })
            .filter_map(|t| t["src_path"].as_str().map(PathBuf::from))
            .collect();
        roots.sort();
        roots.dedup();
        pkgs.insert(
            name.clone(),
            Package {
                name,
                manifest_dir,
                workspace_deps: deps,
                lib_and_bin_roots: roots,
            },
        );
    }
    Ok(pkgs)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// This package's directory, read when the test runs: `cargo test` sets
    /// `CARGO_MANIFEST_DIR` for the test process as `cargo run` does for the
    /// tool (nothing here is compiled in, for the reason of `workspace_root`).
    fn xtask_dir() -> PathBuf {
        PathBuf::from(
            std::env::var_os("CARGO_MANIFEST_DIR")
                .expect("cargo test sets CARGO_MANIFEST_DIR for the test process"),
        )
    }

    fn never_called() -> Result<PathBuf, String> {
        panic!("locate-project must not be consulted here")
    }

    fn located() -> Result<PathBuf, String> {
        Ok(PathBuf::from("/located/by/cargo"))
    }

    #[test]
    fn manifest_dir_of_xtask_gives_its_parent() {
        let dir = xtask_dir();
        let root = workspace_root_from(Some(dir.as_os_str()), never_called).unwrap();
        assert_eq!(root, dir.parent().unwrap());
        assert!(root.join("Cargo.toml").is_file());
    }

    #[test]
    fn missing_or_empty_manifest_dir_falls_back_to_locate_project() {
        assert_eq!(
            workspace_root_from(None, located).unwrap(),
            PathBuf::from("/located/by/cargo")
        );
        assert_eq!(
            workspace_root_from(Some(OsStr::new("")), located).unwrap(),
            PathBuf::from("/located/by/cargo")
        );
    }

    #[test]
    fn manifest_dir_of_another_package_falls_back_to_locate_project() {
        // A CARGO_MANIFEST_DIR inherited from another crate's cargo process.
        let ws = tempfile::tempdir().unwrap();
        std::fs::write(ws.path().join("Cargo.toml"), "[workspace]\n").unwrap();
        let other = ws.path().join("other");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(
            other.join("Cargo.toml"),
            "[package]\nname = \"other\"\n\n[dependencies]\nxtask = \"1\"\n",
        )
        .unwrap();
        assert_eq!(
            workspace_root_from(Some(other.as_os_str()), located).unwrap(),
            PathBuf::from("/located/by/cargo")
        );
        // A directory with no manifest at all.
        let empty = ws.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        assert_eq!(
            workspace_root_from(Some(empty.as_os_str()), located).unwrap(),
            PathBuf::from("/located/by/cargo")
        );
    }

    #[test]
    fn an_xtask_directory_outside_a_workspace_is_not_taken() {
        let top = tempfile::tempdir().unwrap();
        let dir = top.path().join("xtask");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"xtask\"\n").unwrap();
        // No Cargo.toml in the parent: not inside a workspace.
        assert_eq!(root_of_xtask_dir(&dir), None);
        std::fs::write(top.path().join("Cargo.toml"), "[workspace]\n").unwrap();
        assert_eq!(root_of_xtask_dir(&dir), Some(top.path().to_path_buf()));
    }

    #[test]
    fn package_name_is_read_from_the_package_table_only() {
        assert!(declares_package_xtask("[package]\nname = \"xtask\"\n"));
        assert!(declares_package_xtask(
            "[package]\nname=\"xtask\"\nversion = \"1\"\n"
        ));
        assert!(declares_package_xtask(
            &std::fs::read_to_string(xtask_dir().join("Cargo.toml")).unwrap()
        ));
        assert!(!declares_package_xtask("[package]\nname = \"ryo-base\"\n"));
        assert!(!declares_package_xtask(
            "[dependencies]\nname = \"xtask\"\n"
        ));
        assert!(!declares_package_xtask(
            "[package]\nname = \"a\"\n[bin]\nname = \"xtask\"\n"
        ));
        assert!(!declares_package_xtask(
            "[package]\nnamespace = \"xtask\"\n"
        ));
    }

    #[test]
    fn locate_project_output_is_parsed() {
        assert_eq!(
            root_from_locate_output(b"/w/ryo/Cargo.toml\n").unwrap(),
            PathBuf::from("/w/ryo")
        );
        assert!(root_from_locate_output(b"").is_err());
        assert!(root_from_locate_output(b"/w/ryo/README.md\n").is_err());
    }

    #[test]
    fn locate_project_finds_this_workspace_from_a_subdirectory() {
        let dir = xtask_dir();
        let root = locate_workspace_root(&dir.join("src")).unwrap();
        assert_eq!(root, dir.parent().unwrap());
    }
}
