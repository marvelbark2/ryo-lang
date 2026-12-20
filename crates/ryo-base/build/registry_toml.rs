//! Reads the registry files `codes/*.toml` into [`CodeEntry`] values.
//!
//! This file is compiled twice: by the build script, which generates the
//! code constants from what it reads, and by the tests, which run the
//! registry check on the real files and on fixtures. Both include it with
//! `#[path]` beside a module named `registry` that provides `CodeEntry` and
//! `RegistryProblem` (the build script includes `src/registry.rs` itself; the
//! tests re-export `ryo_base::registry`). One reader for both means the build
//! and the check can never disagree about what a file says.

use super::registry::{CodeEntry, RegistryProblem};
use serde::Deserialize;
use std::fs;
use std::path::Path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(default)]
    code: Vec<RawCode>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCode {
    id: Option<String>,
    rule: Option<String>,
    severity: Option<String>,
    title: Option<String>,
}

/// Parses the text of one registry file named `file` (such as `base.toml`).
///
/// An unknown key, a value of the wrong type or a TOML syntax error makes the
/// whole file [`RegistryProblem::FileUnreadable`]; missing fields are left to
/// the registry check.
pub fn read_file(file: &str, text: &str) -> Result<Vec<CodeEntry>, RegistryProblem> {
    let raw: RawFile = toml::from_str(text).map_err(|e| RegistryProblem::FileUnreadable {
        file: file.to_owned(),
        reason: e.to_string().trim_end().replace('\n', " "),
    })?;
    Ok(raw
        .code
        .into_iter()
        .enumerate()
        .map(|(i, c)| CodeEntry {
            file: file.to_owned(),
            index: i + 1,
            id: c.id,
            rule: c.rule,
            severity: c.severity,
            title: c.title,
        })
        .collect())
}

/// Reads every `*.toml` file of `dir`, in the order of their names, and
/// returns all their entries; other files (such as `README.md`) are ignored.
///
/// Every file that cannot be read is reported, not only the first.
pub fn read_dir(dir: &Path) -> Result<Vec<CodeEntry>, Vec<RegistryProblem>> {
    let shown = dir.display().to_string();
    let listing = fs::read_dir(dir).map_err(|e| {
        vec![RegistryProblem::FileUnreadable {
            file: shown.clone(),
            reason: format!("cannot list the registry directory: {e}"),
        }]
    })?;
    let mut names = Vec::new();
    let mut problems = Vec::new();
    for item in listing {
        let item = match item {
            Ok(item) => item,
            Err(e) => {
                problems.push(RegistryProblem::FileUnreadable {
                    file: shown.clone(),
                    reason: format!("cannot list the registry directory: {e}"),
                });
                continue;
            }
        };
        let path = item.path();
        if path.extension().is_some_and(|x| x == "toml") {
            match path.file_name().and_then(|n| n.to_str()) {
                Some(name) => names.push(name.to_owned()),
                None => problems.push(RegistryProblem::FileUnreadable {
                    file: path.display().to_string(),
                    reason: "the file name is not UTF-8".to_owned(),
                }),
            }
        }
    }
    names.sort();
    let mut entries = Vec::new();
    for name in &names {
        let text = match fs::read_to_string(dir.join(name)) {
            Ok(text) => text,
            Err(e) => {
                problems.push(RegistryProblem::FileUnreadable {
                    file: name.clone(),
                    reason: format!("cannot read the file: {e}"),
                });
                continue;
            }
        };
        match read_file(name, &text) {
            Ok(found) => entries.extend(found),
            Err(problem) => problems.push(problem),
        }
    }
    if problems.is_empty() {
        Ok(entries)
    } else {
        Err(problems)
    }
}
