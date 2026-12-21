//! Embeds the signature manifest (`std/sig/**/*.sig`) in the crate.
//!
//! The script lists every `.sig` file under the workspace's `std/sig/`
//! directory, sorted by its path relative to that directory, and writes
//! `$OUT_DIR/std_sig.rs`: an array expression of `ManifestFile` values whose
//! texts are `include_str!`s of the files. `ryo_std::manifest::std_files`
//! returns that array. Other files (the README) are not embedded.
//!
//! The manifest is parsed at run time, not here (see the module
//! documentation of `ryo_std::manifest`); a malformed file is caught by the
//! crate's own tests and reported by `std_library`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let sig_dir = manifest_dir.join("..").join("..").join("std").join("sig");
    println!("cargo:rerun-if-changed=build.rs");
    // A directory is scanned recursively for changes by Cargo.
    println!("cargo:rerun-if-changed={}", sig_dir.display());

    let mut files = Vec::new();
    if sig_dir.is_dir() {
        collect(&sig_dir, &sig_dir, &mut files);
    }
    files.sort();

    let mut out = String::from("&[\n");
    for (relative, absolute) in &files {
        let absolute = absolute
            .to_str()
            .unwrap_or_else(|| panic!("the path {} is not UTF-8", absolute.display()));
        writeln!(
            out,
            "    ManifestFile {{ path: {relative:?}, text: include_str!({absolute:?}) }},"
        )
        .expect("writing to a String");
    }
    out.push(']');

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("std_sig.rs"), out).expect("writing std_sig.rs");
}

/// Adds every `.sig` file under `dir` to `files` as (path relative to
/// `root` with `/` separators, absolute path).
fn collect(root: &Path, dir: &Path, files: &mut Vec<(String, PathBuf)>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()));
    for entry in entries {
        let entry = entry.unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()));
        let path = entry.path();
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            panic!("the file name {} is not UTF-8", path.display());
        };
        if name.starts_with('.') {
            continue;
        }
        let meta =
            fs::metadata(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
        if meta.is_dir() {
            collect(root, &path, files);
        } else if meta.is_file() && name.ends_with(".sig") {
            let relative = path
                .strip_prefix(root)
                .expect("a path under the root")
                .components()
                .map(|c| {
                    c.as_os_str()
                        .to_str()
                        .unwrap_or_else(|| panic!("the path {} is not UTF-8", path.display()))
                })
                .collect::<Vec<_>>()
                .join("/");
            let absolute = fs::canonicalize(&path)
                .unwrap_or_else(|e| panic!("resolving {}: {e}", path.display()));
            files.push((relative, absolute));
        }
    }
}
