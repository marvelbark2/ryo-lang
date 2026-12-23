//! How long a person waits for the first diagnostic: from the start of the
//! process to the first byte of it. The package has no source file, and all
//! that is wrong is `ryo.toml`: it is missing, or there is a section in it that
//! nobody knows. The whole check runs before anything is written (T-TL-01,
//! "Bench").
//!
//! Timing means nothing in a debug build, so the test is ignored there:
//!
//! ```text
//! cargo test --release -p ryo-cli --test start -- --nocapture
//! ```

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const BUDGET: Duration = Duration::from_millis(30);
const STARTS: usize = 40;

/// Starts `ryo check` and waits for the first byte that it writes, which has
/// to be that of a diagnostic.
fn first_byte(directory: &Path) -> Duration {
    let start = Instant::now();
    let mut child = Command::new(env!("CARGO_BIN_EXE_ryo"))
        .arg("check")
        .current_dir(directory)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the program starts");
    let mut stderr = child.stderr.take().expect("it is piped");
    let mut text = vec![0];
    stderr.read_exact(&mut text).expect("a diagnostic");
    let waited = start.elapsed();
    stderr.read_to_end(&mut text).expect("the rest of it");
    child.wait().expect("the program ends");
    assert!(text.starts_with(b"error[CFG"), "the diagnostic is first");
    waited
}

#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "timing is meaningful only in release: cargo test --release -p ryo-cli --test start"
)]
fn the_first_diagnostic_is_there_within_30_ms() {
    let toml = "[package]\nname = \"harbour\"\nedition = \"1\"\nkind = \"lib\"\n\n[nonsense]\n";
    for (name, toml) in [("no ryo.toml", None), ("a wrong ryo.toml", Some(toml))] {
        let package = tempfile::tempdir().expect("a temporary directory");
        if let Some(toml) = toml {
            std::fs::write(package.path().join("ryo.toml"), toml).expect("write a file");
        }
        let starts = (0..STARTS).map(|_| first_byte(package.path()));
        let mut waited: Vec<Duration> = starts.collect();
        waited.sort();
        // The median: a start that the machine has kept waiting says nothing.
        let (least, median, most) = (waited[0], waited[STARTS / 2], waited[STARTS - 1]);
        println!("{name}, {STARTS} starts: least {least:?}, median {median:?}, most {most:?}");
        // Whoever runs the ignored tests too runs this one in a debug build:
        // there it only asks that a diagnostic comes first.
        assert!(
            cfg!(debug_assertions) || median <= BUDGET,
            "{name}: median {median:?}, at most {BUDGET:?}"
        );
    }
}
