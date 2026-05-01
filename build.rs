//! Build-script hook.
//!
//! Captures the commit SHA and build date at compile time and exposes them
//! to the main binary via env-style `env!("RYO_BUILD_*")` lookups. Used by
//! the `ryo version` subcommand so a deployed binary can report exactly what
//! was built without relying on an external VERSION file.

use std::process::Command;

fn main() {
    // Priority order for the commit SHA:
    //   1. RYO_BUILD_SHA_OVERRIDE env var — lets Docker builds (where .git
    //      is typically excluded via .dockerignore) pass the SHA in via
    //      `--build-arg RYO_BUILD_SHA=…`.
    //   2. `git rev-parse HEAD` — normal developer machine + CI.
    //   3. literal "unknown" — source tarball build.
    let sha_full = if let Ok(override_sha) = std::env::var("RYO_BUILD_SHA_OVERRIDE")
        && !override_sha.is_empty()
        && override_sha != "unknown"
    {
        override_sha
    } else {
        let sha = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .output()
            .ok()
            .and_then(|o| {
                if o.status.success() {
                    Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| "unknown".into());

        let dirty = Command::new("git")
            .args(["status", "--porcelain"])
            .output()
            .ok()
            .map(|o| !o.stdout.is_empty())
            .unwrap_or(false);

        if dirty { format!("{sha}-dirty") } else { sha }
    };

    // Reproducible-build support (roadmap #82): honor SOURCE_DATE_EPOCH if the
    // release pipeline sets it, else fall back to the wall-clock build time.
    let date = match std::env::var("SOURCE_DATE_EPOCH") {
        Ok(s) => {
            let secs = s.parse::<i64>().unwrap_or(0);
            format!("{secs}")
        }
        Err(_) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            format!("{now}")
        }
    };

    println!("cargo:rustc-env=RYO_BUILD_SHA={sha_full}");
    println!("cargo:rustc-env=RYO_BUILD_EPOCH={date}");
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/index");
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
    println!("cargo:rerun-if-env-changed=RYO_BUILD_SHA_OVERRIDE");
}
