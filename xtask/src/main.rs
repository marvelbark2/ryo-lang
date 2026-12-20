//! Workspace checks for the Ryo 1.0 tree.
//!
//! Commands:
//! - `cargo xtask layering`      fail on any workspace dependency edge not permitted by plan ch. 4.2
//! - `cargo xtask unsafe-audit`  fail on `unsafe` outside the crates of plan ch. 4.5
//!
//! Both read the workspace through `cargo metadata` and the file system only.
//! Other workspace tools are separate binaries under `src/bin/`, so that
//! parallel tasks never edit this file.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

mod layering;
mod unsafe_audit;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = workspace_root();
    let result = match args.first().map(String::as_str) {
        Some("layering") => layering::run(&root),
        Some("unsafe-audit") => unsafe_audit::run(&root),
        Some("help") | Some("--help") | None => {
            eprintln!("usage: cargo xtask <layering|unsafe-audit>");
            return ExitCode::from(if args.is_empty() { 2 } else { 0 });
        }
        Some(other) => Err(format!("unknown xtask command `{other}`")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

/// The workspace root: the parent of this crate's manifest directory.
pub(crate) fn workspace_root() -> PathBuf {
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    here.parent().map(Path::to_path_buf).unwrap_or(here)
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
